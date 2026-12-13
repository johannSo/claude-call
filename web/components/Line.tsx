"use client";

import { useEffect, useState } from "react";
import { api } from "@/lib/api";
import { duration, phaseText } from "@/lib/format";
import type { LiveCall, TranscriptLine } from "@/lib/types";
import Transcript from "./Transcript";

/** The hero: the state of the phone line, with the live transcript while a call runs. */
export default function Line({
  call,
  lines,
  idle,
}: {
  call: LiveCall | null;
  lines: TranscriptLine[];
  idle: React.ReactNode;
}) {
  const [, tick] = useState(0);
  useEffect(() => {
    if (!call) return;
    const t = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [call]);

  const state = !call ? "idle" : call.status === "ringing" ? "ringing" : call.phase || "listening";
  const headline = !call
    ? "Leitung frei"
    : call.status === "ringing"
      ? call.ringing_on.length > 0
        ? `Klingelt bei ${call.ringing_on.join(", ")}`
        : "Klingelt"
      : phaseText[call.phase] ?? "Verbunden";

  return (
    <section className="line" data-state={state} aria-live="polite">
      <div className="line-top">
        <div className="line-lamp" aria-hidden="true" />
        <div>
          <div className="line-state">{headline}</div>
          {call ? (
            <p className="line-meta">
              <b>{call.reason}</b>
              <span>von {call.source === "test" ? "Echo-Bot (Test)" : call.client_name || "Claude"}</span>
              {call.status === "active" && call.answered_by_name && <span>auf {call.answered_by_name}</span>}
              {call.answered_at && <span className="num">{duration(call.answered_at, null)}</span>}
              {call.status === "active" && !call.connected && <span>Audio getrennt, wartet auf Neuverbindung</span>}
            </p>
          ) : (
            <p className="line-meta">Niemand telefoniert gerade.</p>
          )}
        </div>
        {call && (
          <div className="line-actions">
            <button
              className="danger solid"
              onClick={() => api(`/calls/${call.id}/hangup`, { method: "POST" })}
            >
              Auflegen
            </button>
          </div>
        )}
      </div>
      <div className="wire" />
      {call ? (
        lines.length ? (
          <Transcript lines={lines} autoscroll />
        ) : (
          <p className="idle-copy">{call.status === "ringing" ? "Wartet darauf, dass du abnimmst." : "Noch nichts gesagt."}</p>
        )
      ) : (
        <div className="idle-copy">{idle}</div>
      )}
    </section>
  );
}
