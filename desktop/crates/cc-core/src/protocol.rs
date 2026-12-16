use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

/// Wer anruft (Claude, Codex, Gemini, …). Der Server erkennt das am MCP-Client; `id` wählt das
/// Logo, `name` steht in den Texten. Ältere Server schicken beides nicht, dann ist es Claude.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    #[serde(rename = "agent")]
    pub id: String,
    #[serde(rename = "agent_name")]
    pub name: String,
}

impl Agent {
    pub fn new(id: &str, name: &str) -> Agent {
        Agent {
            id: id.into(),
            name: name.into(),
        }
    }
}

impl Default for Agent {
    fn default() -> Self {
        Agent::new("claude", "Claude")
    }
}

// ---- Event-WebSocket ----

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t")]
pub enum ServerEvent {
    #[serde(rename = "call.ringing")]
    Ringing {
        call_id: String,
        #[serde(flatten)]
        agent: Agent,
        #[serde(default)]
        reason: String,
        expires_at: DateTime<Utc>,
    },
    #[serde(rename = "call.cancelled")]
    Cancelled { call_id: String, why: CancelWhy },
    #[serde(other)]
    Unknown,
}

impl ServerEvent {
    /// Unbekannte oder kaputte Nachrichten werden zu `Unknown`.
    pub fn parse(text: &str) -> ServerEvent {
        serde_json::from_str(text).unwrap_or(ServerEvent::Unknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelWhy {
    AnsweredElsewhere,
    Declined,
    CallerHungUp,
    Timeout,
    Other(String),
}

impl<'de> Deserialize<'de> for CancelWhy {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "answered_elsewhere" => CancelWhy::AnsweredElsewhere,
            "declined" => CancelWhy::Declined,
            "caller_hung_up" => CancelWhy::CallerHungUp,
            "timeout" => CancelWhy::Timeout,
            _ => CancelWhy::Other(s),
        })
    }
}

pub fn hello(client_version: &str) -> String {
    serde_json::json!({"t": "hello", "protocol": PROTOCOL_VERSION, "client_version": client_version})
        .to_string()
}

pub fn presence(active: bool, dnd: bool) -> String {
    serde_json::json!({"t": "presence", "active": active, "dnd": dnd}).to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Replaced,
    BadProtocol,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Reconnect,
    Stop(StopReason),
}

pub fn close_action(code: u16) -> CloseAction {
    match code {
        4000 => CloseAction::Stop(StopReason::Replaced),
        4001 => CloseAction::Stop(StopReason::BadProtocol),
        4003 => CloseAction::Stop(StopReason::Removed),
        _ => CloseAction::Reconnect,
    }
}

// ---- Audio-WebSocket ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Speaking,
    Listening,
    Thinking,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AudioServerMsg {
    Hello {
        codec: String,
        rate: u32,
    },
    State(Phase),
    UttStart(String),
    UttEnd,
    Transcript {
        role: String,
        text: String,
        final_: bool,
        interrupted: bool,
    },
    StopPlayback,
    Bye(String),
    Pong,
    Unknown,
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum RawAudio {
    Hello {
        #[serde(default)]
        codec: String,
        #[serde(default)]
        rate: u32,
    },
    State {
        s: Phase,
    },
    UttStart {
        #[serde(default)]
        text: String,
    },
    UttEnd,
    Transcript {
        #[serde(default)]
        role: String,
        #[serde(default)]
        text: String,
        #[serde(default, rename = "final")]
        final_: bool,
        #[serde(default)]
        interrupted: bool,
    },
    StopPlayback,
    Bye {
        #[serde(default)]
        reason: String,
    },
    Pong,
    #[serde(other)]
    Other,
}

impl AudioServerMsg {
    /// Unbekannte oder kaputte Nachrichten werden zu `Unknown`.
    pub fn parse(text: &str) -> AudioServerMsg {
        match serde_json::from_str::<RawAudio>(text) {
            Ok(RawAudio::Hello { codec, rate }) => AudioServerMsg::Hello { codec, rate },
            Ok(RawAudio::State { s }) => AudioServerMsg::State(s),
            Ok(RawAudio::UttStart { text }) => AudioServerMsg::UttStart(text),
            Ok(RawAudio::UttEnd) => AudioServerMsg::UttEnd,
            Ok(RawAudio::Transcript {
                role,
                text,
                final_,
                interrupted,
            }) => AudioServerMsg::Transcript {
                role,
                text,
                final_,
                interrupted,
            },
            Ok(RawAudio::StopPlayback) => AudioServerMsg::StopPlayback,
            Ok(RawAudio::Bye { reason }) => AudioServerMsg::Bye(reason),
            Ok(RawAudio::Pong) => AudioServerMsg::Pong,
            Ok(RawAudio::Other) | Err(_) => AudioServerMsg::Unknown,
        }
    }
}

pub fn audio_hello() -> String {
    r#"{"t":"hello","codec":"opus"}"#.to_string()
}

pub fn audio_mute(on: bool) -> String {
    serde_json::json!({"t": "mute", "on": on}).to_string()
}

pub const AUDIO_HANGUP: &str = r#"{"t":"hangup"}"#;
pub const AUDIO_PING: &str = r#"{"t":"ping"}"#;

// ---- REST ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
    pub id: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub answered_by: Option<String>,
    #[serde(default)]
    pub answered_by_name: Option<String>,
    pub source: String,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(flatten)]
    pub agent: Agent,
    pub reason: String,
    pub status: String,
    #[serde(default)]
    pub end_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub answered_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub ended_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptLine {
    pub id: i64,
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub interrupted: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallDetail {
    pub call: CallRecord,
    #[serde(default)]
    pub transcript: Vec<TranscriptLine>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ringing() {
        let ev = ServerEvent::parse(
            r#"{"t":"call.ringing","call_id":"c1","reason":"Build fertig","expires_at":"2026-12-13T10:00:30Z"}"#,
        );
        assert_eq!(
            ev,
            ServerEvent::Ringing {
                call_id: "c1".into(),
                agent: Agent::default(),
                reason: "Build fertig".into(),
                expires_at: "2026-12-13T10:00:30Z".parse().unwrap(),
            }
        );
    }

    #[test]
    fn parses_ringing_agent() {
        let ev = ServerEvent::parse(
            r#"{"t":"call.ringing","call_id":"c1","agent":"codex","agent_name":"Codex","reason":"x","expires_at":"2026-12-13T10:00:30Z"}"#,
        );
        let ServerEvent::Ringing { agent, .. } = ev else {
            panic!("{ev:?}")
        };
        assert_eq!(agent, Agent::new("codex", "Codex"));
    }

    #[test]
    fn parses_ringing_with_offset() {
        let ev = ServerEvent::parse(
            r#"{"t":"call.ringing","call_id":"c1","reason":"x","expires_at":"2026-12-13T11:00:30+01:00"}"#,
        );
        let ServerEvent::Ringing { expires_at, .. } = ev else {
            panic!("{ev:?}")
        };
        assert_eq!(
            expires_at,
            "2026-12-13T10:00:30Z".parse::<DateTime<Utc>>().unwrap()
        );
    }

    #[test]
    fn parses_cancelled() {
        for (why, want) in [
            ("answered_elsewhere", CancelWhy::AnsweredElsewhere),
            ("declined", CancelWhy::Declined),
            ("caller_hung_up", CancelWhy::CallerHungUp),
            ("timeout", CancelWhy::Timeout),
            ("seltsam", CancelWhy::Other("seltsam".into())),
        ] {
            let ev = ServerEvent::parse(&format!(
                r#"{{"t":"call.cancelled","call_id":"c1","why":"{why}"}}"#
            ));
            assert_eq!(
                ev,
                ServerEvent::Cancelled {
                    call_id: "c1".into(),
                    why: want
                }
            );
        }
    }

    #[test]
    fn unknown_events_are_unknown() {
        assert_eq!(
            ServerEvent::parse(r#"{"t":"something.new","x":1}"#),
            ServerEvent::Unknown
        );
        assert_eq!(ServerEvent::parse("kein json"), ServerEvent::Unknown);
    }

    #[test]
    fn client_messages() {
        let v: serde_json::Value = serde_json::from_str(&hello("0.1.0")).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"t":"hello","protocol":1,"client_version":"0.1.0"})
        );
        let v: serde_json::Value = serde_json::from_str(&presence(true, false)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"t":"presence","active":true,"dnd":false})
        );
        assert_eq!(audio_hello(), r#"{"t":"hello","codec":"opus"}"#);
        assert_eq!(audio_mute(true), r#"{"on":true,"t":"mute"}"#);
        assert_eq!(AUDIO_HANGUP, r#"{"t":"hangup"}"#);
        assert_eq!(AUDIO_PING, r#"{"t":"ping"}"#);
    }

    #[test]
    fn close_codes() {
        assert_eq!(close_action(4000), CloseAction::Stop(StopReason::Replaced));
        assert_eq!(
            close_action(4001),
            CloseAction::Stop(StopReason::BadProtocol)
        );
        assert_eq!(close_action(4003), CloseAction::Stop(StopReason::Removed));
        assert_eq!(close_action(1006), CloseAction::Reconnect);
        assert_eq!(close_action(1008), CloseAction::Reconnect);
    }

    #[test]
    fn parses_all_audio_messages() {
        use AudioServerMsg as M;
        let p = AudioServerMsg::parse;
        assert_eq!(
            p(r#"{"t":"hello","call_id":"c1","reason":"x","codec":"opus","rate":48000}"#),
            M::Hello {
                codec: "opus".into(),
                rate: 48000
            }
        );
        assert_eq!(
            p(r#"{"t":"state","s":"speaking"}"#),
            M::State(Phase::Speaking)
        );
        assert_eq!(
            p(r#"{"t":"state","s":"listening"}"#),
            M::State(Phase::Listening)
        );
        assert_eq!(
            p(r#"{"t":"state","s":"thinking"}"#),
            M::State(Phase::Thinking)
        );
        assert_eq!(
            p(r#"{"t":"utt_start","text":"Hallo"}"#),
            M::UttStart("Hallo".into())
        );
        assert_eq!(p(r#"{"t":"utt_end"}"#), M::UttEnd);
        assert_eq!(
            p(
                r#"{"t":"transcript","role":"assistant","text":"Hi","final":true,"interrupted":false}"#
            ),
            M::Transcript {
                role: "assistant".into(),
                text: "Hi".into(),
                final_: true,
                interrupted: false
            }
        );
        assert_eq!(p(r#"{"t":"stop_playback"}"#), M::StopPlayback);
        assert_eq!(
            p(r#"{"t":"bye","reason":"user_hung_up"}"#),
            M::Bye("user_hung_up".into())
        );
        assert_eq!(p(r#"{"t":"pong"}"#), M::Pong);
        assert_eq!(p(r#"{"t":"neu"}"#), M::Unknown);
        assert_eq!(p(r#"{"t":"state","s":"dancing"}"#), M::Unknown);
        assert_eq!(p("nope"), M::Unknown);
    }

    #[test]
    fn parses_call_detail() {
        let d: CallDetail = serde_json::from_str(
            r#"{"call":{"id":"c1","device_id":"d","device_name":"Pixel","source":"mcp","client_name":"Claude Code",
            "reason":"Frage","status":"ended","end_reason":"user_hung_up","created_at":"2026-12-13T10:00:00Z",
            "answered_at":"2026-12-13T10:00:05Z","ended_at":null,"answered_by":"d2","answered_by_name":"Laptop"},
            "transcript":[{"id":1,"role":"assistant","text":"Hallo","interrupted":false,"created_at":"2026-12-13T10:00:06Z"}]}"#,
        )
        .unwrap();
        assert_eq!(d.call.answered_by_name.as_deref(), Some("Laptop"));
        assert_eq!(d.call.ended_at, None);
        assert_eq!(d.transcript.len(), 1);
        let rec: CallRecord = serde_json::from_str(
            r#"{"id":"c2","source":"test","reason":"","status":"ringing","created_at":"2026-12-13T10:00:00Z","answered_at":null,"ended_at":null}"#,
        )
        .unwrap();
        assert_eq!(rec.client_name, None);
        // Ein Server ohne Angabe kennt nur Claude.
        assert_eq!(rec.agent, Agent::new("claude", "Claude"));
        let rec: CallRecord = serde_json::from_str(
            r#"{"id":"c3","source":"mcp","agent":"other","agent_name":"Mein Agent","reason":"","status":"ended","created_at":"2026-12-13T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(rec.agent, Agent::new("other", "Mein Agent"));
    }
}
