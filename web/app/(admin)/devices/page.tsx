"use client";

import { QRCodeSVG } from "qrcode.react";
import { useEffect, useState } from "react";
import { ErrorNote, Loading, PageHead, useToast } from "@/components/ui";
import { api, useApi, useEvents } from "@/lib/api";
import { ago } from "@/lib/format";
import type { Device, Pairing } from "@/lib/types";

function pushState(d: Device): { cls: string; text: string } {
  switch (d.push_status) {
    case "ok":
      return { cls: "ok", text: `Push zuletzt zugestellt ${ago(d.push_last_ok_at)}` };
    case "registered":
      return { cls: "ok", text: `UnifiedPush über ${d.push_host}` };
    case "error":
      return { cls: "bad", text: `Push-Fehler: ${d.push_error}` };
    case "gone":
      return { cls: "bad", text: "Push-Endpunkt existiert nicht mehr. Öffne die App, um ihn zu erneuern." };
    default:
      return { cls: "warn", text: "Kein UnifiedPush-Verteiler eingerichtet" };
  }
}

function desktopState(d: Device): { cls: string; text: string } {
  if (!d.connected) return { cls: "warn", text: "getrennt" };
  return d.active ? { cls: "ok", text: "verbunden, aktiv" } : { cls: "warn", text: "verbunden, inaktiv" };
}

function PairingPanel({ onDone }: { onDone: () => void }) {
  const [p, setP] = useState<Pairing>();
  const [err, setErr] = useState<string>();
  const [left, setLeft] = useState(0);

  const create = async () => {
    try {
      setErr(undefined);
      setP(await api<Pairing>("/pairing", { method: "POST" }));
    } catch (e) {
      setErr((e as Error).message);
    }
  };
  useEffect(() => {
    create();
  }, []);
  useEffect(() => {
    if (!p) return;
    const t = setInterval(() => setLeft(Math.max(0, Math.round((new Date(p.expires_at).getTime() - Date.now()) / 1000))), 500);
    return () => clearInterval(t);
  }, [p]);
  useEvents((ev) => {
    // Only a new pairing closes the panel; desktops publish "devices" on every presence change.
    if (ev.type === "devices" && ev.data?.paired) onDone();
  });

  if (err) return <ErrorNote error={err} />;
  if (!p) return <Loading />;
  const expired = left <= 0;
  return (
    <div className="pair">
      <div className="qr" style={{ opacity: expired ? 0.2 : 1 }}>
        <QRCodeSVG value={p.qr_payload} size={196} level="M" marginSize={0} />
      </div>
      <div>
        <h2>Gerät koppeln</h2>
        <ol className="steps">
          <li>Handy: In der Claude-Call-App „Mit Server koppeln“ wählen, diesen Code scannen und einen UnifiedPush-Verteiler wählen, zum Beispiel ntfy.</li>
          <li>Desktop: In Claude Call unter „Koppeln“ Serveradresse und Code eingeben.</li>
        </ol>
        <p className="hint" style={{ marginTop: 14 }}>
          Ohne Kamera: Server <code>{p.server_url}</code>, Code <code>{p.code}</code>
        </p>
        <p style={{ marginTop: 14, display: "flex", gap: 12, alignItems: "center" }}>
          {expired ? (
            <>
              <span className="error-text">Code abgelaufen.</span>
              <button onClick={create}>Neuen Code erzeugen</button>
            </>
          ) : (
            <span className="hint">
              Gültig noch {Math.floor(left / 60)}:{String(left % 60).padStart(2, "0")} min, nur einmal verwendbar.
            </span>
          )}
        </p>
      </div>
    </div>
  );
}

export default function DevicesPage() {
  const { data, error, loading, reload } = useApi<Device[]>("/devices");
  const [pairing, setPairing] = useState(false);
  const toast = useToast();
  useEvents((ev) => {
    if (ev.type === "devices" || ev.type === "call") reload();
  });

  const act = async (fn: () => Promise<unknown>, ok: string) => {
    try {
      await fn();
      toast(ok);
      reload();
    } catch (e) {
      toast((e as Error).message, true);
    }
  };

  return (
    <>
      <PageHead title="Geräte" intro="Die Geräte, die klingeln, wenn Claude anruft. Handys bekommen eine Push-Nachricht, Desktops klingeln, wenn du gerade daran arbeitest.">
        {!pairing && (
          <button className="primary" onClick={() => setPairing(true)}>
            Gerät koppeln
          </button>
        )}
      </PageHead>

      {pairing && (
        <PairingPanel
          onDone={() => {
            setPairing(false);
            reload();
            toast("Gerät gekoppelt");
          }}
        />
      )}

      <section className="section">
        {loading ? (
          <Loading />
        ) : error ? (
          <ErrorNote error={error} />
        ) : data!.length === 0 ? (
          !pairing && (
            <div className="empty">
              <strong>Noch kein Gerät gekoppelt.</strong>
              Erzeuge einen Kopplungscode und gib ihn in der App auf dem Handy oder am Desktop ein.
            </div>
          )
        ) : (
          <div className="rows">
            {data!.map((d) => {
              const ps = d.kind === "desktop" ? desktopState(d) : pushState(d);
              return (
                <div className="row" key={d.id}>
                  <div>
                    <div className="title" style={{ display: "flex", gap: 10, alignItems: "center" }}>
                      {d.name}
                      <span className="pill">{d.kind === "desktop" ? "Desktop" : "Handy"}</span>
                      {d.in_call && <span className="pill ok">im Gespräch</span>}
                    </div>
                    <div className="sub status-text" style={{ marginTop: 4 }}>
                      <span className={`lamp ${ps.cls}`} />
                      {ps.text}
                    </div>
                    <div className="sub">Zuletzt online {ago(d.last_seen_at)}</div>
                  </div>
                  <div className="row-actions">
                    {d.kind !== "desktop" && (
                      <button
                        disabled={!d.push_endpoint}
                        onClick={() => act(() => api(`/devices/${d.id}/test-push`, { method: "POST" }), "Test-Push gesendet")}
                      >
                        Test-Push
                      </button>
                    )}
                    <button
                      disabled={(d.kind === "desktop" ? !d.connected : !d.push_endpoint) || d.in_call}
                      onClick={() => act(() => api(`/devices/${d.id}/test-call`, { method: "POST" }), "Gerät klingelt")}
                    >
                      Testanruf
                    </button>
                    <button
                      className="ghost"
                      onClick={() => {
                        const name = window.prompt("Neuer Name", d.name);
                        if (name) act(() => api(`/devices/${d.id}`, { method: "PATCH", json: { name } }), "Umbenannt");
                      }}
                    >
                      Umbenennen
                    </button>
                    <button
                      className="ghost danger"
                      onClick={() => {
                        if (window.confirm(`${d.name} entkoppeln? Die App muss danach neu gekoppelt werden.`))
                          act(() => api(`/devices/${d.id}`, { method: "DELETE" }), "Entkoppelt");
                      }}
                    >
                      Entkoppeln
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
        <p className="hint" style={{ marginTop: 14 }}>
          Der Testanruf verbindet dich mit einem Echo-Bot: Er wiederholt, was du sagst. „Auflegen“ beendet das Gespräch.
        </p>
      </section>
    </>
  );
}
