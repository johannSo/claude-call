"use client";

import { Suspense, useEffect, useState } from "react";
import { useSearchParams } from "next/navigation";
import { api } from "@/lib/api";
import { BrandMark } from "@/components/ui";

type Info = { request_id: string; client_name: string; redirect_uri: string; scope: string };

function Consent() {
  const id = useSearchParams().get("request");
  const [info, setInfo] = useState<Info>();
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!id) {
      setError("Keine Anfrage angegeben.");
      return;
    }
    api<Info>(`/oauth/requests/${encodeURIComponent(id)}`)
      .then(setInfo)
      .catch((e) => setError((e as Error).message));
  }, [id]);

  const decide = async (approve: boolean) => {
    setBusy(true);
    try {
      const r = await api<{ redirect_to: string }>(`/oauth/requests/${encodeURIComponent(id!)}/${approve ? "approve" : "deny"}`, {
        method: "POST",
      });
      window.location.href = r.redirect_to;
    } catch (e) {
      setError((e as Error).message);
      setBusy(false);
    }
  };

  let host = "";
  try {
    host = info ? new URL(info.redirect_uri).host : "";
  } catch {}

  return (
    <main className="center">
      <div className="panel">
        <span className="brand">
          <BrandMark /> Claude Call
        </span>
        {error ? (
          <p className="notice bad">{error}</p>
        ) : !info ? (
          <p className="muted">Lädt …</p>
        ) : (
          <>
            <div>
              <h1>{info.client_name} möchte dich anrufen dürfen</h1>
              <p className="muted" style={{ marginTop: 10 }}>
                Mit dieser Freigabe kann {info.client_name} dein Handy klingeln lassen, mit dir sprechen und auflegen. Du kannst den
                Zugriff jederzeit unter „Claude verbinden“ widerrufen.
              </p>
            </div>
            <p className="hint">
              Zurück zu <code>{host}</code>
            </p>
            <div style={{ display: "flex", gap: 10 }}>
              <button className="primary" disabled={busy} onClick={() => decide(true)}>
                Erlauben
              </button>
              <button disabled={busy} onClick={() => decide(false)}>
                Ablehnen
              </button>
            </div>
          </>
        )}
      </div>
    </main>
  );
}

export default function ConsentPage() {
  return (
    <Suspense>
      <Consent />
    </Suspense>
  );
}
