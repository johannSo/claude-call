import type { CallRecord, LiveCall } from "./types";

const rtf = new Intl.RelativeTimeFormat("de", { numeric: "auto" });
const dtf = new Intl.DateTimeFormat("de-DE", { dateStyle: "medium", timeStyle: "short" });
const tf = new Intl.DateTimeFormat("de-DE", { hour: "2-digit", minute: "2-digit", second: "2-digit" });

export function ago(iso: string | null | undefined): string {
  if (!iso) return "nie";
  const s = (new Date(iso).getTime() - Date.now()) / 1000;
  const a = Math.abs(s);
  if (a < 45) return "gerade eben";
  if (a < 3600) return rtf.format(Math.round(s / 60), "minute");
  if (a < 86400) return rtf.format(Math.round(s / 3600), "hour");
  if (a < 86400 * 30) return rtf.format(Math.round(s / 86400), "day");
  return dtf.format(new Date(iso));
}

export const dateTime = (iso: string) => dtf.format(new Date(iso));
export const clock = (iso: string) => tf.format(new Date(iso));

export function duration(from: string | null, to: string | null): string {
  if (!from) return "–";
  const ms = (to ? new Date(to).getTime() : Date.now()) - new Date(from).getTime();
  const s = Math.max(0, Math.round(ms / 1000));
  const m = Math.floor(s / 60);
  return m > 0 ? `${m}:${String(s % 60).padStart(2, "0")} min` : `${s} s`;
}

export function bytes(n: number): string {
  if (n >= 1e9) return `${(n / 1e9).toFixed(1).replace(".", ",")} GB`;
  if (n >= 1e6) return `${Math.round(n / 1e6)} MB`;
  return `${Math.round(n / 1e3)} kB`;
}

const endReasons: Record<string, string> = {
  assistant_hung_up: "{agent} hat aufgelegt",
  user_hung_up: "Du hast aufgelegt",
  declined: "Abgelehnt",
  no_answer: "Nicht angenommen",
  connection_lost: "Verbindung abgebrochen",
  orphaned: "{agent} hat nicht mehr geantwortet",
  admin_hung_up: "Im Browser beendet",
  push_failed: "Push fehlgeschlagen",
  server_shutdown: "Server neu gestartet",
  server_restart: "Server neu gestartet",
};

export function endReasonText(c: CallRecord): string {
  const r = c.end_reason ?? "";
  return (endReasons[r] ?? r).replace("{agent}", c.agent_name);
}

export function phaseText(c: LiveCall): string {
  switch (c.phase) {
    case "speaking":
      return `${c.agent_name} spricht`;
    case "listening":
      return "Hört dir zu";
    case "thinking":
      return `${c.agent_name} denkt nach`;
    default:
      return "Verbindet";
  }
}

// answeredOn names the device that answered a call. Older calls only know the one device they
// rang on; a device that answered and was removed since has no name any more.
export function answeredOn(c: CallRecord): string {
  if (c.answered_by_name) return c.answered_by_name;
  if (c.answered_by) return "entfernt";
  return (c.answered_at && c.device_name) || "–";
}
