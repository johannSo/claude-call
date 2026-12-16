"use client";

import Link from "next/link";
import { useState } from "react";
import AgentLogo from "@/components/AgentLogo";
import { ErrorNote, Loading, PageHead } from "@/components/ui";
import { useApi, useEvents } from "@/lib/api";
import { answeredOn, dateTime, duration, endReasonText } from "@/lib/format";
import type { CallRecord } from "@/lib/types";

const PAGE = 30;

export default function CallsPage() {
  const [offset, setOffset] = useState(0);
  const { data, error, loading, reload } = useApi<{ calls: CallRecord[]; total: number }>(`/calls?limit=${PAGE}&offset=${offset}`);
  useEvents((ev) => {
    if (ev.type === "call") reload();
  });

  return (
    <>
      <PageHead title="Anrufe" intro="Jeder Anruf mit Transkript. Audio wird nie gespeichert." />
      {loading ? (
        <Loading />
      ) : error ? (
        <ErrorNote error={error} />
      ) : data!.calls.length === 0 ? (
        <div className="empty">
          <strong>Noch keine Anrufe.</strong>
          Sobald Claude dich anruft oder du einen Testanruf startest, erscheint er hier.
        </div>
      ) : (
        <>
          <div className="rows">
            {data!.calls.map((c) => (
              <Link key={c.id} href={`/calls/view/?id=${c.id}`} className="row with-logo">
                <AgentLogo agent={c.agent} name={c.agent_name} />
                <div>
                  <div className="title">{c.reason}</div>
                  <div className="sub">
                    {dateTime(c.created_at)}, {c.source === "test" ? "Testanruf" : c.agent_name}, Angenommen auf {answeredOn(c)}
                  </div>
                </div>
                <div style={{ textAlign: "right" }}>
                  <div>{c.status === "ended" ? (c.answered_at ? duration(c.answered_at, c.ended_at) : "–") : "läuft"}</div>
                  <div className="hint">{c.status === "ended" ? endReasonText(c) : ""}</div>
                </div>
              </Link>
            ))}
          </div>
          {data!.total > PAGE && (
            <p style={{ marginTop: 16, display: "flex", gap: 8, alignItems: "center" }}>
              <button disabled={offset === 0} onClick={() => setOffset(Math.max(0, offset - PAGE))}>
                Neuere
              </button>
              <button disabled={offset + PAGE >= data!.total} onClick={() => setOffset(offset + PAGE)}>
                Ältere
              </button>
              <span className="hint">
                {offset + 1}–{Math.min(offset + PAGE, data!.total)} von {data!.total}
              </span>
            </p>
          )}
        </>
      )}
    </>
  );
}
