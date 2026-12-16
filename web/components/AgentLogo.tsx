import { BrandMark } from "./ui";

// Logos too bright for the white tile.
const onDark = new Set(["trae", "junie"]);

/**
 * The official logo of the harness that calls (Claude, Codex, …) on a small tile. Unknown harnesses
 * get their first letter, test calls the mark of this app. The name always stands next to it, so
 * the logo itself is hidden from screen readers.
 */
export default function AgentLogo({ agent, name, size = 36, round = false }: { agent: string; name: string; size?: number; round?: boolean }) {
  const cls = ["agent-logo", round && "round", onDark.has(agent) && "on-dark", agent === "other" && "letter"].filter(Boolean).join(" ");
  return (
    <span className={cls} style={{ "--size": `${size}px` } as React.CSSProperties} aria-hidden="true">
      {agent === "test" ? (
        <BrandMark className="" />
      ) : agent === "other" ? (
        [...name][0]?.toUpperCase()
      ) : (
        <img src={`/agents/${agent}.svg`} alt="" />
      )}
    </span>
  );
}
