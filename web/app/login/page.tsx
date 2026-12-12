"use client";

import { Suspense, useState } from "react";
import { useSearchParams } from "next/navigation";
import { api } from "@/lib/api";
import { BrandMark } from "@/components/ui";

function safeNext(n: string | null) {
  return n && n.startsWith("/") && !n.startsWith("//") ? n : "/";
}

function LoginForm() {
  const params = useSearchParams();
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);

  return (
    <main className="center">
      <form
        className="panel"
        onSubmit={async (e) => {
          e.preventDefault();
          setBusy(true);
          setError(undefined);
          try {
            await api("/auth/login", { method: "POST", json: { password } });
            window.location.href = safeNext(params.get("next"));
          } catch (err) {
            setError((err as Error).message);
            setBusy(false);
          }
        }}
      >
        <span className="brand">
          <BrandMark /> Claude Call
        </span>
        <div>
          <h1>Anmelden</h1>
          <p className="muted" style={{ marginTop: 6 }}>
            Mit dem Admin-Passwort aus <code>CLAUDE_CALL_ADMIN_PASSWORD</code>.
          </p>
        </div>
        <label className="field">
          <span>Passwort</span>
          <input
            type="password"
            autoComplete="current-password"
            autoFocus
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            required
          />
        </label>
        {error && <p className="notice bad">{error}</p>}
        <button className="primary" disabled={busy || !password} style={{ justifySelf: "start" }}>
          {busy ? "Melde an …" : "Anmelden"}
        </button>
      </form>
    </main>
  );
}

export default function LoginPage() {
  return (
    <Suspense>
      <LoginForm />
    </Suspense>
  );
}
