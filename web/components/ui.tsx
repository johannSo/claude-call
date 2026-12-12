"use client";

import { createContext, useCallback, useContext, useState } from "react";

export function BrandMark({ className = "brand-mark" }: { className?: string }) {
  // A handset resting on a single line.
  return (
    <svg className={className} viewBox="0 0 32 32" aria-hidden="true">
      <rect x="1" y="1" width="30" height="30" rx="8" fill="currentColor" />
      <path
        d="M10.2 8.5c.6-.6 1.6-.6 2.2 0l1.7 1.8c.5.5.6 1.3.2 1.9l-1 1.6a10.5 10.5 0 0 0 4.9 4.9l1.6-1c.6-.4 1.4-.3 1.9.2l1.8 1.7c.6.6.6 1.6 0 2.2l-1.2 1.2c-1.1 1.1-2.8 1.4-4.2.7a19 19 0 0 1-8.7-8.7c-.7-1.4-.4-3.1.7-4.2Z"
        fill="var(--ground)"
      />
      <rect x="6" y="25" width="20" height="1.6" rx=".8" fill="var(--signal)" />
    </svg>
  );
}

type Toast = { text: string; bad?: boolean } | null;
const ToastCtx = createContext<(text: string, bad?: boolean) => void>(() => {});

export function ToastProvider({ children }: { children: React.ReactNode }) {
  const [toast, setToast] = useState<Toast>(null);
  const show = useCallback((text: string, bad?: boolean) => {
    setToast({ text, bad });
    window.setTimeout(() => setToast((t) => (t?.text === text ? null : t)), 3200);
  }, []);
  return (
    <ToastCtx.Provider value={show}>
      {children}
      {toast && (
        <div className={`toast${toast.bad ? " bad" : ""}`} role="status" aria-live="polite">
          {toast.text}
        </div>
      )}
    </ToastCtx.Provider>
  );
}

export const useToast = () => useContext(ToastCtx);

export function CopyButton({ text, label = "Kopieren" }: { text: string; label?: string }) {
  const [done, setDone] = useState(false);
  return (
    <button
      type="button"
      onClick={async () => {
        await navigator.clipboard.writeText(text);
        setDone(true);
        setTimeout(() => setDone(false), 1500);
      }}
    >
      {done ? "Kopiert" : label}
    </button>
  );
}

export function CodeBlock({ code }: { code: string }) {
  return (
    <div className="codeblock">
      <pre>{code}</pre>
      <CopyButton text={code} />
    </div>
  );
}

export function PageHead({ title, intro, children }: { title: string; intro?: React.ReactNode; children?: React.ReactNode }) {
  return (
    <div className="page-head">
      <div>
        <h1>{title}</h1>
        {intro && <p>{intro}</p>}
      </div>
      {children}
    </div>
  );
}

export function Loading() {
  return <p className="muted">Lädt …</p>;
}

export function ErrorNote({ error }: { error?: string }) {
  if (!error) return null;
  return <p className="notice bad">{error}</p>;
}
