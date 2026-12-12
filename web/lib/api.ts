"use client";

import { useCallback, useEffect, useRef, useState } from "react";

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

/** Calls the Claude Call REST API. Redirects to /login on 401 (except for auth endpoints). */
export async function api<T = unknown>(path: string, init: RequestInit & { json?: unknown } = {}): Promise<T> {
  const headers: Record<string, string> = { "X-Requested-With": "claude-call" };
  let body = init.body;
  if (init.json !== undefined) {
    headers["Content-Type"] = "application/json";
    body = JSON.stringify(init.json);
  }
  const res = await fetch(`/api/v1${path}`, {
    ...init,
    body,
    credentials: "same-origin",
    headers: { ...headers, ...(init.headers as Record<string, string> | undefined) },
  });
  if (res.status === 401 && !path.startsWith("/auth/")) {
    const next = window.location.pathname + window.location.search;
    window.location.href = `/login/?next=${encodeURIComponent(next)}`;
    throw new ApiError(401, "Nicht angemeldet");
  }
  const type = res.headers.get("Content-Type") ?? "";
  if (!res.ok) {
    let msg = res.statusText;
    if (type.includes("json")) {
      const j = await res.json().catch(() => null);
      if (j?.error) msg = j.error;
    }
    throw new ApiError(res.status, msg);
  }
  if (type.includes("json")) return res.json() as Promise<T>;
  return res as unknown as T;
}

/** Loads a resource and reloads it when `deps` change or reload() is called. */
export function useApi<T>(path: string | null) {
  const [data, setData] = useState<T | undefined>();
  const [error, setError] = useState<string | undefined>();
  const [loading, setLoading] = useState(true);
  const seq = useRef(0);

  const reload = useCallback(async () => {
    if (!path) return;
    const n = ++seq.current;
    try {
      const d = await api<T>(path);
      if (n === seq.current) {
        setData(d);
        setError(undefined);
      }
    } catch (e) {
      if (n === seq.current) setError((e as Error).message);
    } finally {
      if (n === seq.current) setLoading(false);
    }
  }, [path]);

  useEffect(() => {
    reload();
  }, [reload]);

  return { data, error, loading, reload, setData };
}

export type ServerEvent = { type: string; data: any; at: string };

/** Subscribes to the server's live event stream. */
export function useEvents(onEvent: (ev: ServerEvent) => void) {
  const ref = useRef(onEvent);
  ref.current = onEvent;
  const [connected, setConnected] = useState(false);
  useEffect(() => {
    const es = new EventSource("/api/v1/events", { withCredentials: true });
    const handle = (e: MessageEvent) => {
      try {
        ref.current(JSON.parse(e.data));
      } catch {
        /* ignore malformed */
      }
    };
    for (const t of ["call", "transcript", "model", "devices", "user_speaking"]) es.addEventListener(t, handle);
    es.onopen = () => setConnected(true);
    es.onerror = () => setConnected(false);
    return () => es.close();
  }, []);
  return connected;
}
