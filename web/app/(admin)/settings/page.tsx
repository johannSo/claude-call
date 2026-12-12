"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";
import { ErrorNote, Loading, PageHead, useToast } from "@/components/ui";
import { api, useApi } from "@/lib/api";
import type { Model, OpenAIConfig, Settings } from "@/lib/types";

function OpenAIFields({ cfg, onChange, kind }: { cfg: OpenAIConfig; onChange: (c: OpenAIConfig) => void; kind: "stt" | "tts" }) {
  const set = (k: keyof OpenAIConfig) => (e: React.ChangeEvent<HTMLInputElement>) => onChange({ ...cfg, [k]: e.target.value });
  return (
    <div className="form-grid">
      <label className="field">
        <span>Basis-URL</span>
        <input type="url" placeholder="http://speaches:8000/v1" value={cfg.base_url} onChange={set("base_url")} />
        <small>Jeder OpenAI-kompatible Dienst, zum Beispiel Speaches oder LocalAI.</small>
      </label>
      <label className="field">
        <span>API-Key</span>
        <input type="password" autoComplete="off" value={cfg.api_key} onChange={set("api_key")} placeholder="optional" />
      </label>
      <label className="field">
        <span>Modell</span>
        <input type="text" value={cfg.model} onChange={set("model")} />
      </label>
      {kind === "tts" ? (
        <label className="field">
          <span>Stimme</span>
          <input type="text" value={cfg.voice} onChange={set("voice")} />
        </label>
      ) : (
        <label className="field">
          <span>Sprache</span>
          <input type="text" value={cfg.language} onChange={set("language")} placeholder="de" />
        </label>
      )}
    </div>
  );
}

function Segmented<T extends string>({ value, options, onChange }: { value: T; options: [T, string][]; onChange: (v: T) => void }) {
  return (
    <div className="segmented" role="group">
      {options.map(([v, label]) => (
        <button key={v} type="button" aria-pressed={value === v} onClick={() => onChange(v)}>
          {label}
        </button>
      ))}
    </div>
  );
}

function NumberField({ label, hint, value, min, max, step = 1, unit, onChange }: {
  label: string; hint?: string; value: number; min: number; max: number; step?: number; unit: string; onChange: (n: number) => void;
}) {
  return (
    <label className="field">
      <span>{label}</span>
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        <input type="number" value={value} min={min} max={max} step={step} onChange={(e) => onChange(Number(e.target.value))} style={{ maxWidth: 120 }} />
        <span className="hint">{unit}</span>
      </div>
      {hint && <small>{hint}</small>}
    </label>
  );
}

export default function SettingsPage() {
  const { data, error, loading } = useApi<Settings>("/settings");
  const models = useApi<Model[]>("/models");
  const [s, setS] = useState<Settings>();
  const [saving, setSaving] = useState(false);
  const [previewing, setPreviewing] = useState(false);
  const [previewText, setPreviewText] = useState("Hallo! Die Tests sind durch. Soll ich das Deployment starten?");
  const audioRef = useRef<HTMLAudioElement>(null);
  const toast = useToast();

  useEffect(() => {
    if (data) setS(structuredClone(data));
  }, [data]);

  if (loading || !s) return error ? <ErrorNote error={error} /> : <Loading />;

  const installed = (kind: Model["kind"]) => (models.data ?? []).filter((m) => m.kind === kind && m.installed);
  const voice = models.data?.find((m) => m.id === s.tts.voice);
  const dirty = JSON.stringify(s) !== JSON.stringify(data);
  const upd = (f: (d: Settings) => void) =>
    setS((cur) => {
      const n = structuredClone(cur!);
      f(n);
      return n;
    });

  const save = async () => {
    setSaving(true);
    try {
      const saved = await api<Settings>("/settings", { method: "PUT", json: s });
      setS(saved);
      Object.assign(data!, saved);
      toast("Gespeichert");
    } catch (e) {
      toast((e as Error).message, true);
    } finally {
      setSaving(false);
    }
  };

  const preview = async () => {
    setPreviewing(true);
    try {
      const res = await api<Response>("/tts/preview", { method: "POST", json: { text: previewText, tts: s.tts } });
      const url = URL.createObjectURL(await res.blob());
      if (audioRef.current) {
        audioRef.current.src = url;
        await audioRef.current.play();
      }
    } catch (e) {
      toast((e as Error).message, true);
    } finally {
      setPreviewing(false);
    }
  };

  return (
    <>
      <PageHead title="Stimme & Gespräch" intro="Wie Claude am Telefon klingt, wie gut es dich versteht und wann es dich anrufen darf.">
        <button className="primary" disabled={!dirty || saving} onClick={save}>
          {saving ? "Speichert …" : dirty ? "Änderungen speichern" : "Gespeichert"}
        </button>
      </PageHead>

      <div className="form-block">
        <header>
          <h2>Stimme</h2>
          <p>Lokale Piper-Stimmen laufen im Container auf der CPU. Weitere Stimmen lädst du unter Sprachmodelle.</p>
        </header>
        <Segmented
          value={s.tts.backend}
          options={[["sherpa", "Lokal (Piper)"], ["openai", "OpenAI-kompatibel"]]}
          onChange={(v) => upd((d) => void (d.tts.backend = v))}
        />
        {s.tts.backend === "sherpa" ? (
          <div className="form-grid">
            <label className="field">
              <span>Stimme</span>
              <select value={s.tts.voice} onChange={(e) => upd((d) => { d.tts.voice = e.target.value; d.tts.speaker = 0; })}>
                {installed("tts").map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}: {m.description}
                  </option>
                ))}
              </select>
              <small>
                Fehlt eine? <Link href="/models/">Stimmen herunterladen</Link>
              </small>
            </label>
            {(voice?.speakers ?? 1) > 1 && (
              <label className="field">
                <span>Sprecher</span>
                <select value={s.tts.speaker} onChange={(e) => upd((d) => void (d.tts.speaker = Number(e.target.value)))}>
                  {Array.from({ length: voice!.speakers! }, (_, i) => (
                    <option key={i} value={i}>
                      Sprecher {i + 1}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>
        ) : (
          <OpenAIFields kind="tts" cfg={s.tts.openai} onChange={(c) => upd((d) => void (d.tts.openai = c))} />
        )}
        <label className="field" style={{ maxWidth: 420 }}>
          <span>Sprechtempo: {s.tts.speed.toFixed(2).replace(".", ",")}×</span>
          <input type="range" min={0.5} max={2} step={0.05} value={s.tts.speed} onChange={(e) => upd((d) => void (d.tts.speed = Number(e.target.value)))} />
        </label>
        <div style={{ display: "flex", gap: 10, alignItems: "end", flexWrap: "wrap" }}>
          <label className="field" style={{ flex: "1 1 320px" }}>
            <span>Probehören</span>
            <input type="text" value={previewText} onChange={(e) => setPreviewText(e.target.value)} />
          </label>
          <button onClick={preview} disabled={previewing}>
            {previewing ? "Erzeugt …" : "Abspielen"}
          </button>
          <audio ref={audioRef} hidden />
        </div>
      </div>

      <div className="form-block">
        <header>
          <h2>Spracherkennung</h2>
          <p>Wandelt, was du sagst, in Text für Claude um.</p>
        </header>
        <Segmented
          value={s.stt.backend}
          options={[["sherpa", "Lokal"], ["openai", "OpenAI-kompatibel"]]}
          onChange={(v) => upd((d) => void (d.stt.backend = v))}
        />
        {s.stt.backend === "sherpa" ? (
          <label className="field" style={{ maxWidth: 520 }}>
            <span>Modell</span>
            <select value={s.stt.model} onChange={(e) => upd((d) => void (d.stt.model = e.target.value))}>
              {installed("stt").map((m) => (
                <option key={m.id} value={m.id}>
                  {m.name}
                </option>
              ))}
            </select>
          </label>
        ) : (
          <OpenAIFields kind="stt" cfg={s.stt.openai} onChange={(c) => upd((d) => void (d.stt.openai = c))} />
        )}
      </div>

      <div className="form-block">
        <header>
          <h2>Gespräch</h2>
          <p>Wie lange gewartet wird und wann du als fertig mit Sprechen giltst.</p>
        </header>
        <div className="form-grid">
          <NumberField label="Pause bis Satzende" unit="ms" min={300} max={3000} step={50} value={s.call.silence_ms}
            hint="So lange Stille, bis deine Antwort an Claude geht." onChange={(n) => upd((d) => void (d.call.silence_ms = n))} />
          <NumberField label="Klingeldauer" unit="s" min={10} max={120} value={s.call.ring_timeout_sec}
            onChange={(n) => upd((d) => void (d.call.ring_timeout_sec = n))} />
          <NumberField label="Warten auf deine Antwort" unit="s" min={10} max={300} value={s.call.listen_timeout_sec}
            onChange={(n) => upd((d) => void (d.call.listen_timeout_sec = n))} />
          <NumberField label="Warten auf Claude" unit="s" min={30} max={600} value={s.call.orphan_timeout_sec}
            hint="Antwortet Claude so lange nicht, legt Claude Call auf." onChange={(n) => upd((d) => void (d.call.orphan_timeout_sec = n))} />
        </div>
        <label className="check">
          <input type="checkbox" checked={s.call.barge_in} onChange={(e) => upd((d) => void (d.call.barge_in = e.target.checked))} />
          <span>
            <b>Ins Wort fallen erlauben</b>
            <small>Wenn du sprichst, während Claude redet, verstummt Claude und hört zu. Bei Echo-Problemen ausschalten.</small>
          </span>
        </label>
        <label className="check">
          <input type="checkbox" checked={s.call.store_transcripts} onChange={(e) => upd((d) => void (d.call.store_transcripts = e.target.checked))} />
          <span>
            <b>Transkripte speichern</b>
            <small>Audio wird nie gespeichert.</small>
          </span>
        </label>
      </div>

      <div className="form-block">
        <header>
          <h2>Erreichbarkeit</h2>
          <p>Schützt dich vor Anrufen zur falschen Zeit. Testanrufe sind davon ausgenommen.</p>
        </header>
        <NumberField label="Höchstens Anrufe pro Stunde" unit="(0 = unbegrenzt)" min={0} max={1000} value={s.call.max_calls_per_hour}
          onChange={(n) => upd((d) => void (d.call.max_calls_per_hour = n))} />
        <label className="check">
          <input type="checkbox" checked={s.call.quiet_hours.enabled}
            onChange={(e) => upd((d) => void (d.call.quiet_hours.enabled = e.target.checked))} />
          <span>
            <b>Ruhezeit</b>
            <small>In diesem Zeitraum bekommt Claude „nicht erreichbar“ zurück.</small>
          </span>
        </label>
        {s.call.quiet_hours.enabled && (
          <div className="form-grid" style={{ maxWidth: 420 }}>
            <label className="field">
              <span>Von</span>
              <input type="time" value={s.call.quiet_hours.start} onChange={(e) => upd((d) => void (d.call.quiet_hours.start = e.target.value))} />
            </label>
            <label className="field">
              <span>Bis</span>
              <input type="time" value={s.call.quiet_hours.end} onChange={(e) => upd((d) => void (d.call.quiet_hours.end = e.target.value))} />
            </label>
          </div>
        )}
      </div>
    </>
  );
}
