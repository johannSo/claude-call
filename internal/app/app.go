// Package app wires all components together (used by cmd/claude-call and the end-to-end tests).
package app

import (
	"context"
	"fmt"
	"io/fs"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"time"

	"github.com/johannSo/claude-call/internal/api"
	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/mcpserver"
	"github.com/johannSo/claude-call/internal/models"
	"github.com/johannSo/claude-call/internal/oauth"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/store"
	"github.com/johannSo/claude-call/internal/voice"
)

type App struct {
	Env      *config.Env
	Log      *slog.Logger
	Store    *store.Store
	Settings *config.SettingsStore
	Bus      *events.Bus
	Models   *models.Manager
	Voice    *voice.Engine
	Calls    *call.Manager
	OAuth    *oauth.Server
	API      *api.API
}

// New builds the app. web may be nil.
func New(ctx context.Context, env *config.Env, web fs.FS, version string, log *slog.Logger) (*App, error) {
	if err := os.MkdirAll(env.DataDir, 0o755); err != nil {
		return nil, err
	}
	st, err := store.Open(filepath.Join(env.DataDir, "claude-call.db"))
	if err != nil {
		return nil, fmt.Errorf("database: %w", err)
	}
	st.EndDanglingCalls(ctx)
	settings, err := config.NewSettingsStore(ctx, st)
	if err != nil {
		st.Close()
		return nil, err
	}
	bus := events.NewBus()
	mm := models.NewManager(env.ModelsDir, bus, log)
	eng := voice.NewEngine(mm, settings, log)
	eng.Reload()
	pusher, err := push.NewSender(ctx, st, env.PublicURL, log)
	if err != nil {
		st.Close()
		return nil, fmt.Errorf("push: %w", err)
	}
	hub := devicehub.New()
	calls := call.NewManager(st, eng, pusher, hub, bus, settings, log)
	oa := oauth.New(st, env.PublicURL, log)
	mcpSrv := mcpserver.New(calls, version, log)
	a := api.New(api.Deps{Env: env, Store: st, Settings: settings, Models: mm, Voice: eng, Calls: calls, Hub: hub,
		Push: pusher, Bus: bus, OAuth: oa, MCP: mcpSrv, Web: web, Log: log, Version: version})
	return &App{Env: env, Log: log, Store: st, Settings: settings, Bus: bus, Models: mm, Voice: eng,
		Calls: calls, OAuth: oa, API: a}, nil
}

func (a *App) Handler() http.Handler { return a.API.Handler() }

// Background runs model installation, voice reloads and cleanup until ctx ends.
func (a *App) Background(ctx context.Context) {
	go func() {
		want := append([]string{}, models.Defaults...)
		s := a.Settings.Get()
		if s.STT.Backend == "sherpa" {
			want = append(want, s.STT.Model)
		}
		if s.TTS.Backend == "sherpa" {
			want = append(want, s.TTS.Voice)
		}
		for _, id := range want {
			if a.Models.Installed(id) || !a.Env.AutoDownload {
				continue
			}
			a.Log.Info("downloading model", "model", id)
			if err := a.Models.Download(id); err != nil {
				a.Log.Error("model download", "model", id, "err", err)
				continue
			}
			a.Models.Wait(ctx, id)
		}
	}()
	go func() {
		ch, cancel := a.Bus.Subscribe()
		defer cancel()
		for {
			select {
			case <-ctx.Done():
				return
			case ev, ok := <-ch:
				if !ok {
					return
				}
				if s, ok := ev.Data.(models.Status); ok && ev.Type == "model" && s.Installed && !s.Downloading {
					a.Voice.Reload()
				}
			}
		}
	}()
	go func() {
		t := time.NewTicker(10 * time.Minute)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				a.Store.Cleanup(ctx)
			}
		}
	}()
}

// Close ends calls and closes the database.
func (a *App) Close() {
	a.Calls.Shutdown()
	a.Store.Close()
}
