"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { Suspense } from "react";
import Transcript from "@/components/Transcript";
import { ErrorNote, Loading, PageHead, useToast } from "@/components/ui";
import { api, useApi, useEvents } from "@/lib/api";
import { dateTime, duration, endReasonText } from "@/lib/format";
import type { CallRecord, LiveCall, TranscriptLine } from "@/lib/types";

type Detail = { call: CallRecord; transcript: TranscriptLine[]; live?: LiveCall };

function CallView() {
  const id = useSearchParams().get("id");
  const router = useRouter();
  const toast = useToast();
  const { data, error, loading, reload, setData } = useApi<Detail>(id ? `/calls/${id}` : null);
  useEvents((ev) => {
    if (ev.type === "transcript" && ev.data.call_id === id) {
      setData((d) => (d ? { ...d, transcript: [...d.transcript, ev.data.line] } : d));
    } else if (ev.type === "call" && ev.data.id === id) {
      reload();
    }
  });

  if (!id) return <ErrorNote error="Kein Anruf ausgewählt." />;
  if (loading) return <Loading />;
  if (!data) return <ErrorNote error={error} />;
  const c = data.call;

  return (
    <>
      <p style={{ marginBottom: 16 }}>
        <Link href="/calls/" className="hint">
          Alle Anrufe
        </Link>
      </p>
      <PageHead title={c.reason}>
        {c.status === "ended" ? (
          <button
            className="ghost danger"
            onClick={async () => {
              if (!window.confirm("Anruf und Transkript löschen?")) return;
              await api(`/calls/${c.id}`, { method: "DELETE" });
              toast("Gelöscht");
              router.push("/calls/");
            }}
          >
            Löschen
          </button>
        ) : (
          <button className="danger solid" onClick={() => api(`/calls/${c.id}/hangup`, { method: "POST" })}>
            Auflegen
          </button>
        )}
      </PageHead>
      <dl className="form-grid" style={{ margin: "0 0 32px" }}>
        {[
          ["Anrufer", c.source === "test" ? "Echo-Bot (Test)" : c.client_name || "Claude"],
          ["Angenommen auf", c.answered_by_name || "–"],
          ["Beginn", dateTime(c.created_at)],
          ["Dauer", c.answered_at ? duration(c.answered_at, c.ended_at) : "nicht angenommen"],
          ["Ende", c.status === "ended" ? endReasonText[c.end_reason ?? ""] ?? c.end_reason : "läuft noch"],
        ].map(([k, v]) => (
          <div key={k}>
            <dt className="hint">{k}</dt>
            <dd style={{ margin: "2px 0 0", fontWeight: 600 }}>{v}</dd>
          </div>
        ))}
      </dl>
      <section className="section" style={{ marginTop: 0 }}>
        <header>
          <h2>Transkript</h2>
        </header>
        {data.transcript.length ? (
          <div style={{ borderTop: "1px solid var(--line)", paddingTop: 20 }}>
            <Transcript lines={data.transcript} />
          </div>
        ) : (
          <div className="empty">
            <strong>Kein Transkript.</strong>
            Entweder wurde nichts gesagt, oder das Speichern von Transkripten ist in den Einstellungen ausgeschaltet.
          </div>
        )}
      </section>
    </>
  );
}

export default function CallViewPage() {
  return (
    <Suspense fallback={<Loading />}>
      <CallView />
    </Suspense>
  );
}
