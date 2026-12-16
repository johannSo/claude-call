"use client";

import { useEffect, useRef } from "react";
import type { TranscriptLine } from "@/lib/types";

export default function Transcript({ lines, agent, autoscroll = false }: { lines: TranscriptLine[]; agent: string; autoscroll?: boolean }) {
  const who = { user: "Du", assistant: agent, system: "System" };
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (autoscroll && ref.current) ref.current.scrollTop = ref.current.scrollHeight;
  }, [lines.length, autoscroll]);
  return (
    <div className="transcript" ref={ref}>
      {lines.map((l, i) => (
        <div key={`${l.id}-${i}`} className={`utt ${l.role}${l.interrupted ? " interrupted" : ""}`}>
          <span className="who">{who[l.role]}</span>
          <span className="text">{l.text}</span>
        </div>
      ))}
    </div>
  );
}
