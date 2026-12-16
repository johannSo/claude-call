"use client";

import { useState } from "react";
import AgentLogo from "@/components/AgentLogo";
import { CodeBlock, CopyButton, ErrorNote, Loading, PageHead, useToast } from "@/components/ui";
import { api, useApi } from "@/lib/api";
import { ago } from "@/lib/format";
import type { APIToken, Grant, Status } from "@/lib/types";

export default function ConnectPage() {
  const status = useApi<Status>("/status");
  const grants = useApi<Grant[]>("/oauth/grants");
  const tokens = useApi<APIToken[]>("/mcp-tokens");
  const [newToken, setNewToken] = useState<{ name: string; secret: string }>();
  const [name, setName] = useState("");
  const toast = useToast();

  if (status.loading) return <Loading />;
  if (!status.data) return <ErrorNote error={status.error} />;
  const url = status.data.mcp_url;

  return (
    <>
      <PageHead
        title="Claude verbinden"
        intro="Claude Call ist ein MCP-Server. Claude Code meldet sich per OAuth an: Du gibst den Zugriff einmal im Browser frei."
      />

      <section className="form-block" style={{ borderTop: 0, paddingTop: 0 }}>
        <header>
          <h2>Claude Code</h2>
          <p>Im Terminal ausführen. Danach in Claude Code <code>/mcp</code> öffnen, „claude-call“ wählen und anmelden.</p>
        </header>
        <CodeBlock code={`claude mcp add --transport http --scope user claude-call ${url}`} />
        <p className="hint">
          Läuft Claude Code auf einem anderen Rechner, muss <code>{url}</code> von dort erreichbar sein, zum Beispiel über Tailscale
          oder einen Cloudflare Tunnel. Die Adresse kommt aus <code>CLAUDE_CALL_PUBLIC_URL</code>.
        </p>
      </section>

      <section className="section">
        <header>
          <h2>Verbundene Clients</h2>
          <p>Per OAuth freigegeben</p>
        </header>
        {grants.data?.length ? (
          <div className="rows">
            {grants.data.map((g) => (
              <div className="row with-logo" key={g.id}>
                <AgentLogo agent={g.agent} name={g.agent_name} />
                <div>
                  <div className="title">{g.client_name || g.client_id}</div>
                  <div className="sub">
                    Freigegeben {ago(g.created_at)}, zuletzt aktiv {ago(g.last_used_at)}
                  </div>
                </div>
                <button
                  className="ghost danger"
                  onClick={async () => {
                    if (!window.confirm(`Zugriff für ${g.client_name} widerrufen?`)) return;
                    await api(`/oauth/grants/${g.id}`, { method: "DELETE" });
                    grants.reload();
                    toast("Zugriff widerrufen");
                  }}
                >
                  Widerrufen
                </button>
              </div>
            ))}
          </div>
        ) : (
          <div className="empty">
            <strong>Noch kein Client verbunden.</strong>
            Nach dem Befehl oben fragt dich Claude Call im Browser, ob Claude Code anrufen darf.
          </div>
        )}
      </section>

      <section className="section">
        <header>
          <h2>Statische Tokens</h2>
          <p>Für Skripte und Clients ohne OAuth</p>
        </header>
        {newToken && (
          <div className="secret" style={{ marginBottom: 16 }}>
            <b>Token „{newToken.name}“ erstellt. Er wird nur jetzt angezeigt.</b>
            <CodeBlock code={`claude mcp add --transport http claude-call ${url} --header "Authorization: Bearer ${newToken.secret}"`} />
            <div>
              <CopyButton text={newToken.secret} label="Nur Token kopieren" />
            </div>
          </div>
        )}
        <form
          style={{ display: "flex", gap: 10, marginBottom: 16, maxWidth: 520 }}
          onSubmit={async (e) => {
            e.preventDefault();
            const r = await api<{ token: APIToken; secret: string }>("/mcp-tokens", { method: "POST", json: { name } });
            setNewToken({ name: r.token.name, secret: r.secret });
            setName("");
            tokens.reload();
          }}
        >
          <input type="text" placeholder="Name, zum Beispiel CI-Runner" value={name} onChange={(e) => setName(e.target.value)} aria-label="Token-Name" />
          <button type="submit">Token erstellen</button>
        </form>
        {tokens.data && tokens.data.length > 0 && (
          <div className="rows">
            {tokens.data.map((t) => (
              <div className="row" key={t.id}>
                <div>
                  <div className="title">{t.name}</div>
                  <div className="sub">
                    Erstellt {ago(t.created_at)}, zuletzt benutzt {ago(t.last_used_at)}
                  </div>
                </div>
                <button
                  className="ghost danger"
                  onClick={async () => {
                    if (!window.confirm(`Token „${t.name}“ löschen?`)) return;
                    await api(`/mcp-tokens/${t.id}`, { method: "DELETE" });
                    tokens.reload();
                  }}
                >
                  Löschen
                </button>
              </div>
            ))}
          </div>
        )}
      </section>
    </>
  );
}
