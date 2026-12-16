"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import AgentLogo from "@/components/AgentLogo";
import Line from "@/components/Line";
import { CodeBlock, ErrorNote, Loading, PageHead } from "@/components/ui";
import { api, useApi, useEvents } from "@/lib/api";
import { ago, duration, endReasonText } from "@/lib/format";
import type { CallRecord, Grant, LiveCall, Status, TranscriptLine } from "@/lib/types";

// ringableText says which devices can ring, e.g. "2 Handys mit UnifiedPush, 1 Desktop."
function ringableText(phones: number, desktops: number): string {
  const parts = [];
  if (phones > 0) parts.push(`${phones} Handy${phones > 1 ? "s" : ""} mit UnifiedPush`);
  if (desktops > 0) parts.push(`${desktops} Desktop${desktops > 1 ? "s" : ""}`);
  return parts.join(", ") + ".";
}

export default function Overview() {
  const status = useApi<Status>("/status");
  const grants = useApi<Grant[]>("/oauth/grants");
  const recent = useApi<{ calls: CallRecord[] }>("/calls?limit=6");
  const [call, setCall] = useState<LiveCall | null>(null);
  const [lines, setLines] = useState<TranscriptLine[]>([]);

  // Pick up a call that is already running when the page opens.
  useEffect(() => {
    const c = status.data?.active_calls?.[0];
    if (c && !call) {
      setCall(c);
      api<{ transcript: TranscriptLine[] }>(`/calls/${c.id}`).then((d) => setLines(d.transcript));
    }
  }, [status.data]); // eslint-disable-line react-hooks/exhaustive-deps

  useEvents((ev) => {
    if (ev.type === "call") {
      const c = ev.data as LiveCall;
      if (c.status === "ended") {
        setCall((cur) => (cur?.id === c.id ? null : cur));
        recent.reload();
      } else {
        setCall((cur) => {
          if (cur?.id !== c.id) setLines([]);
          return c;
        });
      }
    } else if (ev.type === "transcript") {
      setLines((ls) => (call && ev.data.call_id !== call.id ? ls : [...ls, ev.data.line]));
    } else if (ev.type === "devices" || ev.type === "model") {
      status.reload();
    }
  });

  if (status.loading) return <Loading />;
  if (!status.data) return <ErrorNote error={status.error} />;
  const s = status.data;
  const mcpCmd = `claude mcp add --transport http --scope user claude-call ${s.mcp_url}`;

  const steps = [
    {
      done: s.voice_ready,
      title: "Sprachmodelle bereit",
      sub: s.voice_ready
        ? `${s.voice.stt} hört zu, ${s.voice.tts} spricht.`
        : s.voice.stt_error || s.voice.tts_error || "Modelle werden geladen.",
      link: { href: "/models/", label: "Modelle" },
    },
    {
      done: s.devices_can_ring > 0,
      title: "Gerät gekoppelt",
      sub:
        s.devices_can_ring > 0
          ? ringableText(s.devices_with_push, s.devices_can_ring - s.devices_with_push)
          : s.devices > 0
            ? "Gekoppelt, aber noch ohne UnifiedPush-Verteiler."
            : "Scanne den QR-Code mit der Claude-Call-App.",
      link: { href: "/devices/", label: "Geräte" },
    },
    {
      done: (grants.data?.length ?? 0) > 0,
      title: "Claude Code verbunden",
      sub:
        (grants.data?.length ?? 0) > 0
          ? `${grants.data!.map((g) => g.client_name).join(", ")}`
          : "Einmal den MCP-Server hinzufügen und im Browser freigeben.",
      link: { href: "/connect/", label: "Verbinden" },
    },
  ];
  const allDone = steps.every((x) => x.done);

  return (
    <>
      <PageHead title="Übersicht" />
      <Line
        call={call}
        lines={lines}
        idle={
          allDone ? (
            <p>
              Bereit. Bitte Claude in einer Sitzung, dich anzurufen, zum Beispiel: „Ruf mich an, wenn die Tests durch sind.“
            </p>
          ) : (
            <p>
              Noch nicht ganz bereit: {steps.filter((x) => !x.done).length} von 3 Schritten fehlen. Sobald alles steht,
              klingelt hier die Leitung, wenn Claude dich anruft.
            </p>
          )
        }
      />
      {s.quiet_hours_active && (
        <p className="notice" style={{ marginTop: 16 }}>
          Ruhezeit ist aktiv. Claude erreicht dich gerade nicht.
        </p>
      )}

      <section className="section">
        <header>
          <h2>Einrichtung</h2>
        </header>
        <ol className="checklist">
          {steps.map((st) => (
            <li key={st.title} className={st.done ? "done" : ""}>
              <div>
                <div style={{ fontWeight: 600 }}>{st.title}</div>
                <div className="sub">{st.sub}</div>
              </div>
              <Link className="button" href={st.link.href}>
                {st.link.label}
              </Link>
            </li>
          ))}
        </ol>
        {!steps[2].done && (
          <div style={{ marginTop: 16 }}>
            <CodeBlock code={mcpCmd} />
          </div>
        )}
      </section>

      <section className="section">
        <header>
          <h2>Letzte Anrufe</h2>
          <Link href="/calls/" className="hint">
            Alle Anrufe
          </Link>
        </header>
        {recent.data && recent.data.calls.length === 0 ? (
          <div className="empty">
            <strong>Noch keine Anrufe.</strong>
            Starte unter Geräte einen Testanruf, um Mikrofon und Stimme zu prüfen.
          </div>
        ) : (
          <div className="rows">
            {recent.data?.calls.map((c) => (
              <Link key={c.id} href={`/calls/view/?id=${c.id}`} className="row with-logo">
                <AgentLogo agent={c.agent} name={c.agent_name} />
                <div>
                  <div className="title">{c.reason}</div>
                  <div className="sub">
                    {ago(c.created_at)}, {c.source === "test" ? "Testanruf" : c.agent_name}
                  </div>
                </div>
                <span className="hint">
                  {c.status !== "ended"
                    ? "läuft"
                    : c.answered_at
                      ? duration(c.answered_at, c.ended_at)
                      : endReasonText(c)}
                </span>
              </Link>
            ))}
          </div>
        )}
      </section>
    </>
  );
}
