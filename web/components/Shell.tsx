"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { useEffect, useState } from "react";
import { api, useEvents } from "@/lib/api";
import type { LiveCall } from "@/lib/types";
import { BrandMark, ToastProvider } from "./ui";

const items = [
  { href: "/", label: "Übersicht" },
  { href: "/calls/", label: "Anrufe" },
  { href: "/devices/", label: "Geräte" },
  { href: "/connect/", label: "Claude verbinden" },
  { href: "/settings/", label: "Stimme & Gespräch" },
  { href: "/models/", label: "Sprachmodelle" },
];

export default function Shell({ children }: { children: React.ReactNode }) {
  const path = usePathname();
  const [ok, setOk] = useState(false);
  const [open, setOpen] = useState(false);
  const [live, setLive] = useState<LiveCall | null>(null);

  useEffect(() => {
    api<{ authenticated: boolean }>("/auth/session").then((s) => {
      if (!s.authenticated) {
        window.location.href = `/login/?next=${encodeURIComponent(window.location.pathname + window.location.search)}`;
      } else {
        setOk(true);
        api<LiveCall[]>("/calls/active").then((c) => setLive(c[0] ?? null));
      }
    });
  }, []);
  useEffect(() => setOpen(false), [path]);

  useEvents((ev) => {
    if (ev.type !== "call") return;
    const c = ev.data as LiveCall;
    setLive(c.status === "ended" ? null : c);
  });

  if (!ok) return null;

  const isActive = (href: string) => (href === "/" ? path === "/" : path.startsWith(href.replace(/\/$/, "")));

  return (
    <ToastProvider>
      <div className="shell">
        <div className="topbar">
          <Link href="/" className="brand" style={{ padding: 0 }}>
            <BrandMark /> Claude Call
          </Link>
          <button className="ghost" onClick={() => setOpen(true)} aria-label="Menü öffnen">
            Menü
          </button>
        </div>
        <nav className="nav" data-open={open} aria-label="Hauptnavigation">
          <Link href="/" className="brand">
            <BrandMark /> Claude Call
          </Link>
          {items.map((it) => (
            <Link key={it.href} href={it.href} className="item" aria-current={isActive(it.href) ? "page" : undefined}>
              {it.label}
              {it.href === "/" && live && (
                <span className={`lamp ${live.status === "ringing" ? "warn" : "ok"}`} title="Anruf läuft" />
              )}
            </Link>
          ))}
          <div className="spacer" />
          <div className="foot">
            <button
              className="ghost"
              onClick={async () => {
                await api("/auth/logout", { method: "POST" });
                window.location.href = "/login/";
              }}
            >
              Abmelden
            </button>
          </div>
        </nav>
        <main className="main">{children}</main>
      </div>
    </ToastProvider>
  );
}
