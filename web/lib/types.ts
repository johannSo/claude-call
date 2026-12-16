export type Phase = "" | "speaking" | "listening" | "thinking";

export interface LiveCall {
  id: string;
  ringing_on: string[];
  answered_by?: string;
  answered_by_name?: string;
  reason: string;
  source: "mcp" | "test";
  client_name?: string;
  /** Harness that calls ("claude", "codex", … or "other", "test") and its name. */
  agent: string;
  agent_name: string;
  status: "ringing" | "active" | "ended";
  phase: Phase;
  end_reason?: string;
  connected: boolean;
  created_at: string;
  answered_at: string | null;
}

export interface CallRecord {
  id: string;
  device_id: string;
  device_name: string;
  answered_by?: string;
  answered_by_name?: string;
  source: "mcp" | "test";
  client_name?: string;
  /** Harness that calls ("claude", "codex", … or "other", "test") and its name. */
  agent: string;
  agent_name: string;
  reason: string;
  status: "ringing" | "active" | "ended";
  end_reason?: string;
  created_at: string;
  answered_at: string | null;
  ended_at: string | null;
}

export interface TranscriptLine {
  id: number;
  role: "user" | "assistant" | "system";
  text: string;
  interrupted: boolean;
  created_at: string;
}

export interface Device {
  id: string;
  name: string;
  kind: "android" | "desktop";
  connected?: boolean;
  active?: boolean;
  created_at: string;
  last_seen_at: string | null;
  push_endpoint?: string;
  push_host?: string;
  push_status: "none" | "registered" | "ok" | "error" | "gone";
  push_last_ok_at: string | null;
  push_error?: string;
  in_call: boolean;
}

export interface VoiceStatus {
  stt: string;
  stt_error?: string;
  tts: string;
  tts_error?: string;
  vad: boolean;
}

export interface Status {
  version: string;
  public_url: string;
  mcp_url: string;
  voice: VoiceStatus;
  voice_ready: boolean;
  devices: number;
  devices_with_push: number;
  devices_can_ring: number;
  active_calls: LiveCall[];
  missing_models: string[] | null;
  vapid_public_key: string;
  server_time: string;
  quiet_hours_active: boolean;
}

export interface OpenAIConfig {
  base_url: string;
  api_key: string;
  model: string;
  voice: string;
  language: string;
}

export interface Settings {
  stt: { backend: "sherpa" | "openai"; model: string; openai: OpenAIConfig };
  tts: { backend: "sherpa" | "openai"; voice: string; speaker: number; speed: number; openai: OpenAIConfig };
  call: {
    ring_timeout_sec: number;
    listen_timeout_sec: number;
    orphan_timeout_sec: number;
    silence_ms: number;
    barge_in: boolean;
    max_calls_per_hour: number;
    store_transcripts: boolean;
    quiet_hours: { enabled: boolean; start: string; end: string };
  };
}

export interface Model {
  id: string;
  kind: "stt" | "tts" | "vad";
  name: string;
  description: string;
  languages: string;
  size_bytes: number;
  speakers?: number;
  installed: boolean;
  downloading: boolean;
  progress: number;
  error?: string;
}

export interface APIToken {
  id: string;
  name: string;
  created_at: string;
  last_used_at: string | null;
}

export interface Grant {
  id: string;
  client_id: string;
  client_name: string;
  agent: string;
  agent_name: string;
  scope: string;
  created_at: string;
  last_used_at: string | null;
}

export interface Pairing {
  code: string;
  expires_at: string;
  qr_payload: string;
  server_url: string;
}
