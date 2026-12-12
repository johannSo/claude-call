// Command claude-call is the Claude Call server: MCP tools that phone you, speech pipeline and admin UI.
package main

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"syscall"
	"time"

	claudecall "github.com/johannSo/claude-call"
	"github.com/johannSo/claude-call/internal/app"
	"github.com/johannSo/claude-call/internal/config"
)

var version = "dev"

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "claude-call:", err)
		os.Exit(1)
	}
}

func run() error {
	level := slog.LevelInfo
	if os.Getenv("CLAUDE_CALL_LOG_LEVEL") == "debug" {
		level = slog.LevelDebug
	}
	log := slog.New(slog.NewTextHandler(os.Stdout, &slog.HandlerOptions{Level: level}))

	env, err := config.LoadEnv()
	if err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	var web fs.FS = claudecall.WebFS()
	if env.WebDir != "" {
		web = os.DirFS(env.WebDir)
	}
	a, err := app.New(ctx, env, web, version, log)
	if err != nil {
		return err
	}
	defer a.Close()
	a.Background(ctx)

	srv := &http.Server{Addr: env.Addr, Handler: a.Handler(), ReadHeaderTimeout: 10 * time.Second}
	errCh := make(chan error, 1)
	go func() {
		log.Info("claude-call listening", "addr", env.Addr, "public_url", env.PublicURL, "mcp", a.OAuth.ResourceURL(), "version", version)
		errCh <- srv.ListenAndServe()
	}()
	select {
	case err := <-errCh:
		if !errors.Is(err, http.ErrServerClosed) {
			return err
		}
	case <-ctx.Done():
	}
	log.Info("shutting down")
	a.Calls.Shutdown()
	shCtx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	srv.Shutdown(shCtx)
	return nil
}
