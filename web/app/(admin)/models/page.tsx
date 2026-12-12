"use client";

import { ErrorNote, Loading, PageHead, useToast } from "@/components/ui";
import { api, useApi, useEvents } from "@/lib/api";
import { bytes } from "@/lib/format";
import type { Model, Settings } from "@/lib/types";

const groups: [Model["kind"], string, string][] = [
  ["stt", "Spracherkennung", "Versteht, was du sagst."],
  ["tts", "Stimmen", "Deutsche Piper-Stimmen, laufen auf der CPU."],
  ["vad", "Pausenerkennung", "Erkennt, wann du anfängst und aufhörst zu sprechen. Immer nötig."],
];

export default function ModelsPage() {
  const { data, error, loading, setData, reload } = useApi<Model[]>("/models");
  const settings = useApi<Settings>("/settings");
  const toast = useToast();
  useEvents((ev) => {
    if (ev.type !== "model") return;
    const m = ev.data as Model;
    setData((list) => list?.map((x) => (x.id === m.id ? m : x)));
  });

  if (loading) return <Loading />;
  if (!data) return <ErrorNote error={error} />;

  const inUse = (id: string) =>
    id === "silero-vad" ||
    (settings.data?.stt.backend === "sherpa" && settings.data.stt.model === id) ||
    (settings.data?.tts.backend === "sherpa" && settings.data.tts.voice === id);

  return (
    <>
      <PageHead title="Sprachmodelle" intro="Alles läuft lokal im Container. Modelle werden einmal heruntergeladen und im Datenverzeichnis gespeichert." />
      {groups.map(([kind, title, desc]) => (
        <section className="section" key={kind}>
          <header>
            <h2>{title}</h2>
            <p>{desc}</p>
          </header>
          <div className="rows">
            {data
              .filter((m) => m.kind === kind)
              .map((m) => (
                <div className="row" key={m.id}>
                  <div>
                    <div className="title" style={{ display: "flex", gap: 10, alignItems: "center" }}>
                      {m.name}
                      {inUse(m.id) && <span className="pill ok">aktiv</span>}
                    </div>
                    <div className="sub">
                      {m.description} {m.languages && `Sprachen: ${m.languages}.`} {bytes(m.size_bytes)}
                    </div>
                    {m.downloading && (
                      <div className="progress" aria-label={`${Math.round(m.progress * 100)} Prozent`}>
                        <div style={{ width: `${Math.round(m.progress * 100)}%` }} />
                      </div>
                    )}
                    {m.error && <div className="sub error-text">{m.error}</div>}
                  </div>
                  <div className="row-actions">
                    {m.downloading ? (
                      <span className="hint">{Math.round(m.progress * 100)} %</span>
                    ) : m.installed ? (
                      <button
                        className="ghost danger"
                        disabled={inUse(m.id)}
                        title={inUse(m.id) ? "Wird gerade benutzt" : undefined}
                        onClick={async () => {
                          if (!window.confirm(`${m.name} löschen?`)) return;
                          try {
                            await api(`/models/${m.id}`, { method: "DELETE" });
                            reload();
                          } catch (e) {
                            toast((e as Error).message, true);
                          }
                        }}
                      >
                        Löschen
                      </button>
                    ) : (
                      <button
                        onClick={async () => {
                          try {
                            await api(`/models/${m.id}/download`, { method: "POST" });
                            setData((l) => l?.map((x) => (x.id === m.id ? { ...x, downloading: true, progress: 0, error: undefined } : x)));
                          } catch (e) {
                            toast((e as Error).message, true);
                          }
                        }}
                      >
                        Herunterladen
                      </button>
                    )}
                  </div>
                </div>
              ))}
          </div>
        </section>
      ))}
    </>
  );
}
