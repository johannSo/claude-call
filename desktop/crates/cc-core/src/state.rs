//! Reine Zustandsmaschine des Clients: Eingaben rein, Effekte raus, keine Ein- und Ausgabe.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use crate::backoff::Backoff;
use crate::protocol::{Agent, AudioServerMsg, CancelWhy, Phase, ServerEvent, StopReason};

/// So lange nach dem Erscheinen des Overlays (`Input::OverlayShown`) wird ein Enter ignoriert.
pub const ENTER_GUARD: Duration = Duration::from_millis(500);
/// So lange bleibt der Hinweis „Auf anderem Gerät angenommen“ stehen.
pub const NOTE_HOLD: Duration = Duration::from_secs(2);
/// So lange muss eine Verbindung stehen, bevor der Backoff wieder bei 1 s beginnt.
pub const STABLE: Duration = Duration::from_secs(30);
pub const NOTE_ELSEWHERE: &str = "Auf anderem Gerät angenommen";
/// Endtext eines Gesprächs, das wegen des Ruhezustands beendet wurde.
pub const SLEEP_ENDED: &str = "Wegen Ruhezustand beendet";

#[derive(Debug, Clone, PartialEq)]
pub enum AcceptOutcome {
    Ok,
    AnsweredElsewhere,
    Gone,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// `generation` ist die aus dem passenden `Effect::Connect`; Meldungen alter Verbindungen
    /// werden ignoriert.
    Connected {
        generation: u64,
    },
    Disconnected {
        generation: u64,
        stop: Option<StopReason>,
    },
    Unauthorized,
    /// `now_utc` dient dem Vergleich mit `expires_at` des Servers.
    Event {
        ev: ServerEvent,
        now_utc: DateTime<Utc>,
    },
    Presence {
        active: bool,
        dnd: bool,
    },
    /// Die Oberfläche hat das Overlay für `call_id` tatsächlich gezeigt (erstes Bild auf dem
    /// Schirm). Erst ab hier läuft die Enter-Sperre.
    OverlayShown {
        call_id: String,
    },
    UserAccept {
        via_key: bool,
    },
    UserDecline,
    UserHangup,
    UserMute(bool),
    /// Ergebnis von `SendAccept(call_id)`. Ein Ergebnis für einen anderen Anruf als den,
    /// der gerade angenommen wird, startet nichts.
    AcceptResult {
        call_id: String,
        outcome: AcceptOutcome,
    },
    AudioMsg(AudioServerMsg),
    AudioClosed,
    /// `now_utc` dient nur dem Vergleich mit `expires_at` des Servers.
    Tick {
        now_utc: DateTime<Utc>,
    },
    Sleep,
    Wake,
    /// Neu gekoppelt (neues Token): sofort mit neuer Generation verbinden, auch nach
    /// `Unauthorized` oder `Removed`.
    Paired,
    /// Entkoppelt: Verbindung trennen, laufenden Anruf beenden, bis `Paired` nicht neu verbinden.
    Unpaired,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    ShowOverlay,
    HideOverlay,
    StartRingtone,
    StopRingtone,
    SendAccept(String),
    SendDecline(String),
    StartAudio(String),
    StopAudio,
    SendHangup,
    /// Auflegen per REST für einen Anruf, dessen Annahme nach der Absage noch durchkam.
    SendHangupRest(String),
    SendMute(bool),
    SendPresence {
        active: bool,
        dnd: bool,
    },
    NotifyMissed {
        call_id: String,
        agent: Agent,
        reason: String,
    },
    OpenCallWindow,
    /// Neue Verbindung; `generation` kommt mit `Connected` und `Disconnected` zurück.
    Connect {
        generation: u64,
    },
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    Unpaired,
    Connecting,
    Connected,
    Backoff {
        retry_in: Duration,
    },
    Unauthorized,
    /// Der Server hat das Protokoll des Clients abgelehnt (4001).
    Outdated,
    Removed,
    Replaced,
    /// Der Rechner schläft; die Verbindung ist bewusst getrennt.
    Sleeping,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptEntry {
    pub role: String,
    pub text: String,
    pub interrupted: bool,
    pub final_: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallView {
    Idle,
    Ringing {
        call_id: String,
        reason: String,
        note: Option<&'static str>,
    },
    Connecting,
    InCall {
        phase: Phase,
        transcript: Vec<TranscriptEntry>,
        started: Instant,
        muted: bool,
    },
    Ended {
        text: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresenceState {
    pub active: bool,
    pub dnd: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub conn: ConnState,
    pub call: CallView,
    /// Wer im aktuellen (oder zuletzt beendeten) Anruf dran ist.
    pub agent: Agent,
    pub presence: PresenceState,
}

#[derive(Debug)]
enum Call {
    Idle,
    Ringing {
        call_id: String,
        reason: String,
        expires_at: DateTime<Utc>,
        /// Seit wann das Overlay auf dem Schirm ist (`Input::OverlayShown`); vorher zählt Enter nicht.
        shown: Option<Instant>,
        /// Gesetzt, sobald der Anruf woanders angenommen wurde; das Overlay bleibt bis `hide_at`.
        note: Option<(&'static str, Instant)>,
    },
    /// Annehmen ist unterwegs; das Overlay bleibt, bis das Ergebnis da ist.
    Accepting {
        call_id: String,
        reason: String,
        expires_at: DateTime<Utc>,
        shown: Option<Instant>,
    },
    Talking {
        phase: Phase,
        transcript: Vec<TranscriptEntry>,
        started: Instant,
        muted: bool,
    },
    Ended {
        text: String,
    },
}

#[derive(Debug)]
enum Conn {
    Connecting,
    Connected,
    Backoff {
        until: Instant,
    },
    Unauthorized,
    Outdated,
    Removed,
    Replaced,
    Sleeping,
    /// Entkoppelt (`Input::Unpaired`); erst `Input::Paired` verbindet wieder.
    Forgotten,
}

#[derive(Debug)]
pub struct Machine {
    conn: Conn,
    unpaired: bool,
    sleeping: bool,
    backoff: Backoff,
    /// Seit wann die Verbindung steht; nach `STABLE` wird der Backoff zurückgesetzt.
    connected_at: Option<Instant>,
    generation: u64,
    /// Anruf, dessen Annahme unterwegs war, als er abgesagt wurde.
    abandoned_accept: Option<String>,
    rng: u64,
    presence: PresenceState,
    call: Call,
    /// Anrufer des laufenden Anrufs; gilt, bis der nächste klingelt.
    agent: Agent,
    last_now: Option<Instant>,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine {
    /// Startet im Zustand `Connecting`: der Controller verbindet sich beim Start selbst.
    pub fn new() -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self::with_seed(seed)
    }

    /// Wie `new`, mit festem Startwert für die Streuung des Backoffs (für Tests).
    pub fn with_seed(seed: u64) -> Self {
        Self {
            conn: Conn::Connecting,
            unpaired: false,
            sleeping: false,
            backoff: Backoff::new(),
            connected_at: None,
            generation: 0,
            abandoned_accept: None,
            rng: seed | 1,
            presence: PresenceState {
                active: true,
                dnd: false,
            },
            call: Call::Idle,
            agent: Agent::default(),
            last_now: None,
        }
    }

    /// Noch kein Token: `snapshot().conn` ist `Unpaired`, bis `Connected` oder `Wake` kommt.
    pub fn unpaired() -> Self {
        Self {
            unpaired: true,
            ..Self::new()
        }
    }

    /// Das Token ist da: ab jetzt nicht mehr „nicht gekoppelt“, auch während des Verbindens.
    pub fn set_paired(&mut self) {
        self.unpaired = false;
    }

    /// Nummer der aktuellen Verbindung (die erste, vom Controller beim Start geöffnete, ist 0).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Zufallszahl in 0..1 (xorshift64) für die Streuung des Backoffs.
    fn jitter(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        (x >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn snapshot(&self) -> Snapshot {
        let now = self.last_now;
        let conn = if self.unpaired && matches!(self.conn, Conn::Connecting) {
            ConnState::Unpaired
        } else {
            match &self.conn {
                Conn::Connecting => ConnState::Connecting,
                Conn::Connected => ConnState::Connected,
                Conn::Backoff { until } => ConnState::Backoff {
                    retry_in: now.map_or(Duration::ZERO, |n| until.saturating_duration_since(n)),
                },
                Conn::Unauthorized => ConnState::Unauthorized,
                Conn::Outdated => ConnState::Outdated,
                Conn::Removed => ConnState::Removed,
                Conn::Replaced => ConnState::Replaced,
                Conn::Sleeping => ConnState::Sleeping,
                Conn::Forgotten => ConnState::Unpaired,
            }
        };
        let call = match &self.call {
            Call::Idle => CallView::Idle,
            Call::Ringing {
                call_id,
                reason,
                note,
                ..
            } => CallView::Ringing {
                call_id: call_id.clone(),
                reason: reason.clone(),
                note: note.map(|(n, _)| n),
            },
            Call::Accepting { .. } => CallView::Connecting,
            Call::Talking {
                phase,
                transcript,
                started,
                muted,
            } => CallView::InCall {
                phase: *phase,
                transcript: transcript.clone(),
                started: *started,
                muted: *muted,
            },
            Call::Ended { text } => CallView::Ended { text: text.clone() },
        };
        Snapshot {
            conn,
            call,
            agent: self.agent.clone(),
            presence: self.presence,
        }
    }

    pub fn handle(&mut self, input: Input, now: Instant) -> Vec<Effect> {
        self.last_now = Some(now);
        let mut fx = Vec::new();
        match input {
            Input::Connected { generation } => {
                if generation != self.generation || matches!(self.conn, Conn::Sleeping) {
                    return fx;
                }
                self.unpaired = false;
                self.conn = Conn::Connected;
                self.connected_at = Some(now);
                fx.push(Effect::SendPresence {
                    active: self.presence.active,
                    dnd: self.presence.dnd,
                });
            }
            Input::Disconnected { generation, stop } => {
                if generation != self.generation || matches!(self.conn, Conn::Sleeping) {
                    return fx;
                }
                self.connected_at = None;
                self.drop_ringing(&mut fx);
                self.conn = match stop {
                    Some(StopReason::Removed) => Conn::Removed,
                    Some(StopReason::Replaced) => Conn::Replaced,
                    Some(StopReason::BadProtocol) => Conn::Outdated,
                    None => {
                        let r = self.jitter();
                        let wait = self.backoff.next(r);
                        Conn::Backoff { until: now + wait }
                    }
                };
            }
            Input::Unauthorized => {
                self.drop_ringing(&mut fx);
                self.conn = Conn::Unauthorized;
            }
            Input::Presence { active, dnd } => {
                let new = PresenceState { active, dnd };
                if new != self.presence {
                    self.presence = new;
                    if matches!(self.conn, Conn::Connected) {
                        fx.push(Effect::SendPresence { active, dnd });
                    }
                }
            }
            Input::Sleep => {
                self.sleeping = true;
                self.drop_ringing(&mut fx);
                match std::mem::replace(&mut self.call, Call::Idle) {
                    Call::Talking { .. } => {
                        // Bewusst auflegen: nach dem Aufwachen wäre das Gespräch ohnehin tot.
                        fx.push(Effect::SendHangup);
                        fx.push(Effect::StopAudio);
                        self.call = Call::Ended {
                            text: SLEEP_ENDED.into(),
                        };
                    }
                    Call::Accepting { call_id, .. } => {
                        // Kommt die Annahme noch durch, legt `SendHangupRest` auf.
                        self.abandoned_accept = Some(call_id);
                        fx.push(Effect::HideOverlay);
                        self.call = Call::Ended {
                            text: SLEEP_ENDED.into(),
                        };
                    }
                    other => self.call = other,
                }
                // Meldungen der getrennten Verbindung, die noch unterwegs sind, gelten nicht mehr.
                self.generation += 1;
                self.connected_at = None;
                if !matches!(
                    self.conn,
                    Conn::Unauthorized
                        | Conn::Outdated
                        | Conn::Removed
                        | Conn::Replaced
                        | Conn::Forgotten
                ) {
                    self.conn = Conn::Sleeping;
                }
                fx.push(Effect::Disconnect);
            }
            Input::Wake => {
                self.sleeping = false;
                if !matches!(
                    self.conn,
                    Conn::Unauthorized
                        | Conn::Outdated
                        | Conn::Removed
                        | Conn::Replaced
                        | Conn::Forgotten
                ) {
                    self.unpaired = false;
                    self.backoff.reset();
                    self.connected_at = None;
                    self.drop_ringing(&mut fx);
                    self.conn = Conn::Connecting;
                    self.generation += 1;
                    fx.push(Effect::Connect {
                        generation: self.generation,
                    });
                }
            }
            Input::Paired => {
                self.unpaired = false;
                self.backoff.reset();
                self.connected_at = None;
                self.drop_ringing(&mut fx);
                self.generation += 1;
                if self.sleeping {
                    // Nach dem Aufwachen verbindet `Wake`.
                    self.conn = Conn::Sleeping;
                } else {
                    self.conn = Conn::Connecting;
                    fx.push(Effect::Connect {
                        generation: self.generation,
                    });
                }
            }
            Input::Unpaired => {
                self.drop_ringing(&mut fx);
                match std::mem::replace(&mut self.call, Call::Idle) {
                    Call::Talking { .. } => {
                        fx.push(Effect::SendHangup);
                        fx.push(Effect::StopAudio);
                        self.call = Call::Ended {
                            text: "Entkoppelt".into(),
                        };
                    }
                    Call::Accepting { call_id, .. } => {
                        self.abandoned_accept = Some(call_id);
                        fx.push(Effect::HideOverlay);
                    }
                    other => self.call = other,
                }
                self.generation += 1;
                self.connected_at = None;
                self.conn = Conn::Forgotten;
                fx.push(Effect::Disconnect);
            }
            Input::OverlayShown { call_id } => {
                if let Call::Ringing {
                    call_id: cur,
                    shown: shown @ None,
                    ..
                } = &mut self.call
                    && *cur == call_id
                {
                    *shown = Some(now);
                }
            }
            Input::Tick { now_utc } => self.tick(now, now_utc, &mut fx),
            Input::Event { ev, now_utc } => self.event(ev, now, now_utc, &mut fx),
            Input::UserAccept { via_key } => {
                if let Call::Ringing {
                    call_id,
                    reason,
                    expires_at,
                    shown,
                    note: None,
                } = &self.call
                    && !(via_key
                        && shown.is_none_or(|t| now.saturating_duration_since(t) < ENTER_GUARD))
                {
                    fx.push(Effect::SendAccept(call_id.clone()));
                    fx.push(Effect::StopRingtone);
                    self.call = Call::Accepting {
                        call_id: call_id.clone(),
                        reason: reason.clone(),
                        expires_at: *expires_at,
                        shown: *shown,
                    };
                }
            }
            Input::UserDecline => {
                if let Call::Ringing { call_id, note, .. } = &self.call {
                    if note.is_none() {
                        fx.push(Effect::SendDecline(call_id.clone()));
                        fx.push(Effect::HideOverlay);
                        fx.push(Effect::StopRingtone);
                    } else {
                        fx.push(Effect::HideOverlay);
                    }
                    self.call = Call::Idle;
                }
            }
            Input::AcceptResult { call_id, outcome } => {
                self.accept_result(call_id, outcome, now, &mut fx)
            }
            Input::UserHangup => {
                if matches!(self.call, Call::Talking { .. }) {
                    fx.push(Effect::SendHangup);
                    fx.push(Effect::StopAudio);
                    self.call = Call::Ended {
                        text: "Aufgelegt".into(),
                    };
                }
            }
            Input::UserMute(on) => {
                if let Call::Talking { muted, .. } = &mut self.call {
                    *muted = on;
                    fx.push(Effect::SendMute(on));
                }
            }
            Input::AudioMsg(msg) => self.audio_msg(msg, &mut fx),
            Input::AudioClosed => {
                if matches!(self.call, Call::Talking { .. }) {
                    self.call = Call::Ended {
                        text: "Verbindung getrennt".into(),
                    };
                }
            }
        }
        fx
    }

    /// Ein klingelnder (oder gerade angenommener) Anruf gilt nach einem Verbindungsabbruch
    /// nicht mehr: der Server schickt ihn beim Neuverbinden noch einmal, wenn er noch klingelt.
    fn drop_ringing(&mut self, fx: &mut Vec<Effect>) {
        if let Call::Ringing { note, .. } = &self.call {
            if note.is_none() {
                fx.push(Effect::HideOverlay);
                fx.push(Effect::StopRingtone);
            } else {
                fx.push(Effect::HideOverlay);
            }
            self.call = Call::Idle;
        }
    }

    fn tick(&mut self, now: Instant, now_utc: DateTime<Utc>, fx: &mut Vec<Effect>) {
        if let Conn::Backoff { until } = self.conn
            && now >= until
            && !self.sleeping
        {
            self.conn = Conn::Connecting;
            self.generation += 1;
            fx.push(Effect::Connect {
                generation: self.generation,
            });
        }
        if let (Conn::Connected, Some(at)) = (&self.conn, self.connected_at)
            && now.saturating_duration_since(at) >= STABLE
        {
            self.backoff.reset();
            self.connected_at = None;
        }
        match &self.call {
            Call::Ringing {
                note: Some((_, hide_at)),
                ..
            } if now >= *hide_at => {
                fx.push(Effect::HideOverlay);
                self.call = Call::Idle;
            }
            Call::Ringing {
                call_id,
                reason,
                expires_at,
                note: None,
                ..
            } if now_utc >= *expires_at => {
                fx.push(Effect::HideOverlay);
                fx.push(Effect::StopRingtone);
                fx.push(Effect::NotifyMissed {
                    call_id: call_id.clone(),
                    agent: self.agent.clone(),
                    reason: reason.clone(),
                });
                self.call = Call::Idle;
            }
            _ => {}
        }
    }

    fn event(
        &mut self,
        ev: ServerEvent,
        now: Instant,
        now_utc: DateTime<Utc>,
        fx: &mut Vec<Effect>,
    ) {
        match ev {
            ServerEvent::Ringing {
                call_id,
                agent,
                reason,
                expires_at,
            } => {
                if expires_at > now_utc && matches!(self.call, Call::Idle | Call::Ended { .. }) {
                    self.agent = agent;
                    self.call = Call::Ringing {
                        call_id,
                        reason,
                        expires_at,
                        shown: None,
                        note: None,
                    };
                    fx.push(Effect::ShowOverlay);
                    fx.push(Effect::StartRingtone);
                }
            }
            ServerEvent::Cancelled { call_id, why } => match &self.call {
                Call::Ringing {
                    call_id: cur,
                    reason,
                    note: None,
                    ..
                } if *cur == call_id => {
                    fx.push(Effect::StopRingtone);
                    match why {
                        CancelWhy::AnsweredElsewhere => self.show_note(now),
                        CancelWhy::Timeout => {
                            fx.push(Effect::HideOverlay);
                            fx.push(Effect::NotifyMissed {
                                call_id,
                                agent: self.agent.clone(),
                                reason: reason.clone(),
                            });
                            self.call = Call::Idle;
                        }
                        CancelWhy::Declined | CancelWhy::CallerHungUp | CancelWhy::Other(_) => {
                            fx.push(Effect::HideOverlay);
                            self.call = Call::Idle;
                        }
                    }
                }
                Call::Accepting { call_id: cur, .. } if *cur == call_id => match why {
                    CancelWhy::AnsweredElsewhere => self.show_note(now),
                    _ => {
                        // Die Annahme ist schon unterwegs: kommt sie doch noch durch,
                        // muss der Anruf per REST beendet werden.
                        self.abandoned_accept = Some(call_id);
                        fx.push(Effect::HideOverlay);
                        self.call = Call::Idle;
                    }
                },
                _ => {}
            },
            ServerEvent::Unknown => {}
        }
    }

    /// Zeigt „Auf anderem Gerät angenommen“ und merkt, wann das Overlay verschwindet.
    /// Ein späteres `AcceptResult` fällt danach ins Leere, es startet also kein Audio mehr.
    fn show_note(&mut self, now: Instant) {
        let old = std::mem::replace(&mut self.call, Call::Idle);
        let (call_id, reason, expires_at, shown) = match old {
            Call::Ringing {
                call_id,
                reason,
                expires_at,
                shown,
                ..
            }
            | Call::Accepting {
                call_id,
                reason,
                expires_at,
                shown,
            } => (call_id, reason, expires_at, shown),
            other => {
                self.call = other;
                return;
            }
        };
        self.call = Call::Ringing {
            call_id,
            reason,
            expires_at,
            shown,
            note: Some((NOTE_ELSEWHERE, now + NOTE_HOLD)),
        };
    }

    fn accept_result(
        &mut self,
        result_id: String,
        outcome: AcceptOutcome,
        now: Instant,
        fx: &mut Vec<Effect>,
    ) {
        let call_id = match &self.call {
            Call::Accepting { call_id, .. } if *call_id == result_id => call_id,
            _ => {
                if self.abandoned_accept.as_deref() == Some(result_id.as_str()) {
                    self.abandoned_accept = None;
                    if outcome == AcceptOutcome::Ok {
                        fx.push(Effect::SendHangupRest(result_id));
                    }
                }
                return;
            }
        };
        match outcome {
            AcceptOutcome::Ok => {
                fx.push(Effect::StartAudio(call_id.clone()));
                fx.push(Effect::HideOverlay);
                fx.push(Effect::OpenCallWindow);
                self.call = Call::Talking {
                    phase: Phase::Listening,
                    transcript: Vec::new(),
                    started: now,
                    muted: false,
                };
            }
            AcceptOutcome::AnsweredElsewhere => self.show_note(now),
            AcceptOutcome::Gone => {
                fx.push(Effect::HideOverlay);
                self.call = Call::Idle;
            }
            AcceptOutcome::Failed(msg) => {
                fx.push(Effect::HideOverlay);
                self.call = Call::Ended {
                    text: format!("Annehmen fehlgeschlagen: {msg}"),
                };
            }
        }
    }

    fn audio_msg(&mut self, msg: AudioServerMsg, fx: &mut Vec<Effect>) {
        let Call::Talking {
            phase, transcript, ..
        } = &mut self.call
        else {
            return;
        };
        match msg {
            AudioServerMsg::State(p) => *phase = p,
            AudioServerMsg::Transcript {
                role,
                text,
                final_,
                interrupted,
            } => {
                // Eine Zwischenfassung derselben Rolle wird durch die nächste ersetzt.
                if let Some(last) = transcript.last()
                    && !last.final_
                    && last.role == role
                {
                    transcript.pop();
                }
                transcript.push(TranscriptEntry {
                    role,
                    text,
                    interrupted,
                    final_,
                });
            }
            AudioServerMsg::Bye(reason) => {
                fx.push(Effect::StopAudio);
                self.call = Call::Ended {
                    text: end_text(&reason).into(),
                };
            }
            AudioServerMsg::Hello { .. }
            | AudioServerMsg::UttStart(_)
            | AudioServerMsg::UttEnd
            | AudioServerMsg::StopPlayback
            | AudioServerMsg::Pong
            | AudioServerMsg::Unknown => {}
        }
    }
}

fn end_text(reason: &str) -> &'static str {
    match reason {
        "admin_hung_up" => "Vom Server beendet",
        "connection_lost" => "Verbindung verloren",
        "server_shutdown" => "Server wird neu gestartet",
        "declined" | "no_answer" => "Nicht angenommen",
        _ => "Gespräch beendet",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "call-1";

    fn res(id: &str, outcome: AcceptOutcome) -> Input {
        Input::AcceptResult {
            call_id: id.into(),
            outcome,
        }
    }

    struct H {
        m: Machine,
        t0: Instant,
        utc0: DateTime<Utc>,
    }

    impl H {
        fn new() -> Self {
            let mut m = Machine::with_seed(7);
            let t0 = Instant::now();
            m.handle(
                Input::Connected {
                    generation: m.generation(),
                },
                t0,
            );
            Self {
                m,
                t0,
                utc0: "2026-12-13T10:00:00Z".parse().unwrap(),
            }
        }
        fn at(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }
        fn ringing(&mut self, id: &str, ms: u64) -> Vec<Effect> {
            let ev = ServerEvent::Ringing {
                call_id: id.into(),
                agent: codex(),
                reason: "Build fertig".into(),
                expires_at: self.utc0 + chrono::Duration::seconds(30),
            };
            self.m.handle(
                Input::Event {
                    ev,
                    now_utc: self.utc0,
                },
                self.at(ms),
            )
        }
        fn cancel(&mut self, id: &str, why: CancelWhy, ms: u64) -> Vec<Effect> {
            let ev = ServerEvent::Cancelled {
                call_id: id.into(),
                why,
            };
            self.m.handle(
                Input::Event {
                    ev,
                    now_utc: self.utc0,
                },
                self.at(ms),
            )
        }
        fn tick(&mut self, ms: u64, utc_secs: i64) -> Vec<Effect> {
            let now_utc = self.utc0 + chrono::Duration::seconds(utc_secs);
            self.m.handle(Input::Tick { now_utc }, self.at(ms))
        }
        fn accept_ok(&mut self) {
            self.ringing(ID, 0);
            self.m
                .handle(Input::UserAccept { via_key: false }, self.at(10));
            self.m.handle(res(ID, AcceptOutcome::Ok), self.at(20));
        }
    }

    fn codex() -> Agent {
        Agent::new("codex", "Codex")
    }

    fn note(h: &H) -> Option<&'static str> {
        match h.m.snapshot().call {
            CallView::Ringing { note, .. } => note,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ringing_shows_overlay_once() {
        let mut h = H::new();
        assert_eq!(
            h.ringing(ID, 0),
            vec![Effect::ShowOverlay, Effect::StartRingtone]
        );
        assert_eq!(
            h.m.snapshot().call,
            CallView::Ringing {
                call_id: ID.into(),
                reason: "Build fertig".into(),
                note: None
            }
        );
    }

    #[test]
    fn caller_stays_until_next_ring() {
        let mut h = H::new();
        assert_eq!(h.m.snapshot().agent, Agent::default());
        h.accept_ok();
        assert_eq!(h.m.snapshot().agent, codex());
        // Ein zweiter Anruf während des Gesprächs ändert nichts am Anrufer.
        let ev = ServerEvent::Ringing {
            call_id: "c9".into(),
            agent: Agent::new("gemini", "Gemini"),
            reason: "x".into(),
            expires_at: h.utc0 + chrono::Duration::seconds(30),
        };
        let now_utc = h.utc0;
        h.m.handle(Input::Event { ev, now_utc }, h.at(30));
        assert_eq!(h.m.snapshot().agent, codex());
        h.m.handle(Input::UserHangup, h.at(40));
        assert!(matches!(h.m.snapshot().call, CallView::Ended { .. }));
        assert_eq!(h.m.snapshot().agent, codex());
    }

    #[test]
    fn duplicate_ringing_no_effects() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(h.ringing(ID, 100), vec![]);
    }

    #[test]
    fn expiry_notifies_missed() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(h.tick(1000, 29), vec![]);
        assert_eq!(
            h.tick(2000, 30),
            vec![
                Effect::HideOverlay,
                Effect::StopRingtone,
                Effect::NotifyMissed {
                    call_id: ID.into(),
                    agent: codex(),
                    reason: "Build fertig".into()
                }
            ]
        );
        assert_eq!(h.m.snapshot().call, CallView::Idle);
        assert_eq!(h.tick(3000, 31), vec![]);
    }

    #[test]
    fn cancel_elsewhere_shows_note_then_hides() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(
            h.cancel(ID, CancelWhy::AnsweredElsewhere, 1000),
            vec![Effect::StopRingtone]
        );
        assert_eq!(note(&h), Some("Auf anderem Gerät angenommen"));
        assert_eq!(h.tick(2900, 3), vec![]);
        // Auch ein abgelaufenes expires_at meldet währenddessen nichts als verpasst.
        assert_eq!(h.tick(2990, 31), vec![]);
        assert_eq!(h.tick(3000, 3), vec![Effect::HideOverlay]);
        assert_eq!(h.m.snapshot().call, CallView::Idle);
    }

    #[test]
    fn cancel_timeout_notifies_declined_and_hung_up_hide() {
        let mut h = H::new();
        h.ringing(ID, 0);
        let e = h.cancel(ID, CancelWhy::Timeout, 100);
        assert!(e.contains(&Effect::NotifyMissed {
            call_id: ID.into(),
            agent: codex(),
            reason: "Build fertig".into()
        }));
        assert!(e.contains(&Effect::HideOverlay) && e.contains(&Effect::StopRingtone));
        for why in [CancelWhy::Declined, CancelWhy::CallerHungUp] {
            let mut h = H::new();
            h.ringing(ID, 0);
            let e = h.cancel(ID, why, 100);
            assert!(e.contains(&Effect::HideOverlay) && e.contains(&Effect::StopRingtone));
            assert!(!e.iter().any(|x| matches!(x, Effect::NotifyMissed { .. })));
            assert_eq!(h.m.snapshot().call, CallView::Idle);
        }
    }

    #[test]
    fn cancel_other_call_ignored() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(h.cancel("other", CancelWhy::Declined, 100), vec![]);
        assert!(matches!(h.m.snapshot().call, CallView::Ringing { .. }));
        let mut h = H::new();
        assert_eq!(h.cancel(ID, CancelWhy::Declined, 100), vec![]);
    }

    #[test]
    fn enter_guard_blocks_early_enter() {
        let mut h = H::new();
        h.ringing(ID, 0);
        let enter = Input::UserAccept { via_key: true };
        // Solange die Oberfläche das Overlay nicht gezeigt hat, zählt Enter nicht.
        assert_eq!(h.m.handle(enter.clone(), h.at(800)), vec![]);
        // Eine Meldung für einen anderen Anruf startet die Sperre nicht.
        h.m.handle(
            Input::OverlayShown {
                call_id: "other".into(),
            },
            h.at(900),
        );
        assert_eq!(h.m.handle(enter.clone(), h.at(950)), vec![]);
        // Die 500 ms zählen ab dem Zeigen, nicht ab dem Klingel-Event.
        h.m.handle(Input::OverlayShown { call_id: ID.into() }, h.at(1000));
        assert_eq!(h.m.handle(enter.clone(), h.at(1499)), vec![]);
        assert!(matches!(h.m.snapshot().call, CallView::Ringing { .. }));
        assert_eq!(
            h.m.handle(enter, h.at(1500)),
            vec![Effect::SendAccept(ID.into()), Effect::StopRingtone]
        );
        assert_eq!(h.m.snapshot().call, CallView::Connecting);
    }

    #[test]
    fn overlay_shown_again_does_not_restart_guard() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::OverlayShown { call_id: ID.into() }, h.at(100));
        // Ein zweites Bild (etwa nach einem neuen Grund) verlängert die Sperre nicht.
        h.m.handle(Input::OverlayShown { call_id: ID.into() }, h.at(500));
        assert_eq!(
            h.m.handle(Input::UserAccept { via_key: true }, h.at(600)),
            vec![Effect::SendAccept(ID.into()), Effect::StopRingtone]
        );
    }

    #[test]
    fn click_accept_allowed_early() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(
            h.m.handle(Input::UserAccept { via_key: false }, h.at(10)),
            vec![Effect::SendAccept(ID.into()), Effect::StopRingtone]
        );
    }

    #[test]
    fn accept_ok_starts_audio() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        assert_eq!(
            h.m.handle(res(ID, AcceptOutcome::Ok), h.at(20)),
            vec![
                Effect::StartAudio(ID.into()),
                Effect::HideOverlay,
                Effect::OpenCallWindow
            ]
        );
        assert!(matches!(
            h.m.snapshot().call,
            CallView::InCall {
                phase: Phase::Listening,
                muted: false,
                ..
            }
        ));
    }

    #[test]
    fn accept_conflict_shows_elsewhere() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        let e =
            h.m.handle(res(ID, AcceptOutcome::AnsweredElsewhere), h.at(20));
        assert!(!e.iter().any(|x| matches!(x, Effect::StartAudio(_))));
        assert_eq!(note(&h), Some(NOTE_ELSEWHERE));
        assert_eq!(h.tick(2019, 1), vec![]);
        assert_eq!(h.tick(2020, 1), vec![Effect::HideOverlay]);
    }

    #[test]
    fn cancel_during_accept_prevents_audio() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        h.cancel(ID, CancelWhy::AnsweredElsewhere, 15);
        assert_eq!(note(&h), Some(NOTE_ELSEWHERE));
        // Ein spätes 200 startet kein Audio mehr.
        let e = h.m.handle(res(ID, AcceptOutcome::Ok), h.at(20));
        assert!(!e.iter().any(|x| matches!(x, Effect::StartAudio(_))));
        assert!(matches!(h.m.snapshot().call, CallView::Ringing { .. }));
    }

    #[test]
    fn accept_gone_hides() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        assert_eq!(
            h.m.handle(res(ID, AcceptOutcome::Gone), h.at(20)),
            vec![Effect::HideOverlay]
        );
        assert_eq!(h.m.snapshot().call, CallView::Idle);
    }

    #[test]
    fn decline_sends_and_hides() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(
            h.m.handle(Input::UserDecline, h.at(10)),
            vec![
                Effect::SendDecline(ID.into()),
                Effect::HideOverlay,
                Effect::StopRingtone
            ]
        );
        assert_eq!(h.m.snapshot().call, CallView::Idle);
    }

    #[test]
    fn hangup_stops_audio() {
        let mut h = H::new();
        h.accept_ok();
        assert_eq!(
            h.m.handle(Input::UserHangup, h.at(100)),
            vec![Effect::SendHangup, Effect::StopAudio]
        );
        assert!(matches!(h.m.snapshot().call, CallView::Ended { .. }));
    }

    #[test]
    fn in_call_updates_and_end() {
        let mut h = H::new();
        h.accept_ok();
        h.m.handle(
            Input::AudioMsg(AudioServerMsg::State(Phase::Speaking)),
            h.at(30),
        );
        assert_eq!(
            h.m.handle(Input::UserMute(true), h.at(40)),
            vec![Effect::SendMute(true)]
        );
        let tr = |text: &str, final_| {
            Input::AudioMsg(AudioServerMsg::Transcript {
                role: "assistant".into(),
                text: text.into(),
                final_,
                interrupted: false,
            })
        };
        h.m.handle(tr("Hal", false), h.at(50));
        h.m.handle(tr("Hallo", true), h.at(60));
        h.m.handle(tr("Wie", false), h.at(70));
        let CallView::InCall {
            phase,
            transcript,
            muted,
            ..
        } = h.m.snapshot().call
        else {
            panic!()
        };
        assert_eq!(phase, Phase::Speaking);
        assert!(muted);
        let texts: Vec<_> = transcript.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["Hallo", "Wie"]);
        h.m.handle(
            Input::AudioMsg(AudioServerMsg::Bye("user_hung_up".into())),
            h.at(80),
        );
        assert!(matches!(h.m.snapshot().call, CallView::Ended { .. }));
        // Ein späteres Schließen ändert nichts mehr.
        let before = h.m.snapshot().call;
        h.m.handle(Input::AudioClosed, h.at(90));
        assert_eq!(h.m.snapshot().call, before);
    }

    #[test]
    fn audio_closed_ends_call() {
        let mut h = H::new();
        h.accept_ok();
        h.m.handle(Input::AudioClosed, h.at(50));
        assert_eq!(
            h.m.snapshot().call,
            CallView::Ended {
                text: "Verbindung getrennt".into()
            }
        );
    }

    #[test]
    fn reconnect_drops_ringing() {
        let mut h = H::new();
        h.ringing(ID, 0);
        let e = h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(100),
        );
        assert_eq!(e, vec![Effect::HideOverlay, Effect::StopRingtone]);
        assert_eq!(h.m.snapshot().call, CallView::Idle);
        assert!(matches!(h.m.snapshot().conn, ConnState::Backoff { .. }));
    }

    #[test]
    fn backoff_then_connect_on_tick() {
        let mut h = H::new();
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(0),
        );
        let ConnState::Backoff { retry_in } = h.m.snapshot().conn else {
            panic!()
        };
        assert!(retry_in >= Duration::from_millis(800) && retry_in <= Duration::from_millis(1200));
        assert_eq!(h.tick(700, 0), vec![]);
        assert_eq!(h.tick(1300, 0), vec![Effect::Connect { generation: 1 }]);
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
        assert_eq!(h.tick(1400, 0), vec![]);
    }

    #[test]
    fn stop_codes_do_not_reconnect() {
        for (stop, want) in [
            (StopReason::Removed, ConnState::Removed),
            (StopReason::Replaced, ConnState::Replaced),
            (StopReason::BadProtocol, ConnState::Outdated),
        ] {
            let mut h = H::new();
            let e = h.m.handle(
                Input::Disconnected {
                    generation: h.m.generation(),
                    stop: Some(stop),
                },
                h.at(0),
            );
            assert!(!e.iter().any(|x| matches!(x, Effect::Connect { .. })));
            assert_eq!(h.m.snapshot().conn, want);
            assert_eq!(h.tick(120_000, 0), vec![]);
        }
        let mut h = H::new();
        h.m.handle(Input::Unauthorized, h.at(0));
        assert_eq!(h.m.snapshot().conn, ConnState::Unauthorized);
        assert_eq!(h.tick(120_000, 0), vec![]);
    }

    #[test]
    fn connected_sends_presence() {
        let mut m = Machine::with_seed(1);
        let t = Instant::now();
        m.handle(
            Input::Presence {
                active: false,
                dnd: true,
            },
            t,
        );
        assert_eq!(
            m.handle(
                Input::Connected {
                    generation: m.generation()
                },
                t
            ),
            vec![Effect::SendPresence {
                active: false,
                dnd: true
            }]
        );
        assert_eq!(m.snapshot().conn, ConnState::Connected);
        assert_eq!(
            m.handle(
                Input::Presence {
                    active: true,
                    dnd: true
                },
                t
            ),
            vec![Effect::SendPresence {
                active: true,
                dnd: true
            }]
        );
        assert_eq!(
            m.handle(
                Input::Presence {
                    active: true,
                    dnd: true
                },
                t
            ),
            vec![]
        );
        m.handle(
            Input::Disconnected {
                generation: m.generation(),
                stop: None,
            },
            t,
        );
        assert_eq!(
            m.handle(
                Input::Presence {
                    active: true,
                    dnd: false
                },
                t
            ),
            vec![]
        );
    }

    #[test]
    fn backoff_resets_only_after_stable() {
        let retry = |h: &H| match h.m.snapshot().conn {
            ConnState::Backoff { retry_in } => retry_in,
            other => panic!("{other:?}"),
        };
        let mut h = H::new();
        for _ in 0..3 {
            h.m.handle(
                Input::Disconnected {
                    generation: h.m.generation(),
                    stop: None,
                },
                h.at(0),
            );
        }
        // Verbindung steht, bricht aber sofort wieder ab: der Backoff läuft weiter.
        h.m.handle(
            Input::Connected {
                generation: h.m.generation(),
            },
            h.at(0),
        );
        h.tick(10_000, 0);
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(10_000),
        );
        assert!(retry(&h) >= Duration::from_millis(6400), "{:?}", retry(&h));
        // Nach 30 s stabiler Verbindung beginnt er wieder bei 1 s.
        h.m.handle(
            Input::Connected {
                generation: h.m.generation(),
            },
            h.at(20_000),
        );
        h.tick(49_000, 0);
        h.tick(50_000, 0);
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(50_100),
        );
        assert!(retry(&h) <= Duration::from_millis(1200), "{:?}", retry(&h));
    }

    #[test]
    fn stale_disconnect_after_wake_ignored() {
        let mut h = H::new();
        let old = h.m.generation();
        h.m.handle(Input::Sleep, h.at(10));
        let e = h.m.handle(Input::Wake, h.at(20));
        let Some(Effect::Connect { generation }) = e.first().cloned() else {
            panic!("{e:?}")
        };
        assert_ne!(generation, old);
        // Der alte Socket meldet sich verspätet.
        let e = h.m.handle(
            Input::Disconnected {
                generation: old,
                stop: None,
            },
            h.at(30),
        );
        assert_eq!(e, vec![]);
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
        assert_eq!(h.tick(60_000, 0), vec![]);
        assert_eq!(
            h.m.handle(Input::Connected { generation: old }, h.at(40)),
            vec![]
        );
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
        h.m.handle(Input::Connected { generation }, h.at(50));
        assert_eq!(h.m.snapshot().conn, ConnState::Connected);
    }

    #[test]
    fn expired_ringing_ignored() {
        let mut h = H::new();
        for secs in [30, 31] {
            let ev = ServerEvent::Ringing {
                call_id: ID.into(),
                agent: codex(),
                reason: "x".into(),
                expires_at: h.utc0 + chrono::Duration::seconds(secs),
            };
            let now_utc = h.utc0 + chrono::Duration::seconds(30);
            let e = h.m.handle(Input::Event { ev, now_utc }, h.at(0));
            if secs == 30 {
                assert_eq!(e, vec![]);
                assert_eq!(h.m.snapshot().call, CallView::Idle);
            } else {
                assert_eq!(e, vec![Effect::ShowOverlay, Effect::StartRingtone]);
            }
        }
    }

    #[test]
    fn late_accept_ok_after_cancel_hangs_up() {
        for why in [
            CancelWhy::Declined,
            CancelWhy::CallerHungUp,
            CancelWhy::Timeout,
        ] {
            let mut h = H::new();
            h.ringing(ID, 0);
            h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
            let e = h.cancel(ID, why, 15);
            assert!(e.contains(&Effect::HideOverlay));
            assert!(!e.iter().any(|x| matches!(x, Effect::NotifyMissed { .. })));
            let e = h.m.handle(res(ID, AcceptOutcome::Ok), h.at(20));
            assert_eq!(e, vec![Effect::SendHangupRest(ID.into())]);
            assert_eq!(h.m.snapshot().call, CallView::Idle);
        }
    }

    #[test]
    fn accept_result_for_other_call_ignored() {
        let mut h = H::new();
        // A wird angenommen und abgesagt, bevor das Ergebnis da ist.
        h.ringing("call-a", 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        h.cancel("call-a", CancelWhy::CallerHungUp, 15);
        // B klingelt und wird angenommen.
        h.ringing("call-b", 100);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(110));
        // Das späte Ergebnis von A darf B nicht starten, A wird per REST beendet.
        let e = h.m.handle(res("call-a", AcceptOutcome::Ok), h.at(120));
        assert_eq!(e, vec![Effect::SendHangupRest("call-a".into())]);
        assert_eq!(h.m.snapshot().call, CallView::Connecting);
        // Ein Ergebnis für einen ganz fremden Anruf ändert nichts.
        let e =
            h.m.handle(res("call-x", AcceptOutcome::AnsweredElsewhere), h.at(125));
        assert_eq!(e, vec![]);
        assert_eq!(h.m.snapshot().call, CallView::Connecting);
        // Erst das Ergebnis von B startet Audio für B.
        let e = h.m.handle(res("call-b", AcceptOutcome::Ok), h.at(130));
        assert_eq!(e[0], Effect::StartAudio("call-b".into()));
    }

    #[test]
    fn sleep_during_call_hangs_up() {
        let mut h = H::new();
        h.accept_ok();
        let old = h.m.generation();
        let e = h.m.handle(Input::Sleep, h.at(100));
        assert_eq!(
            e,
            vec![Effect::SendHangup, Effect::StopAudio, Effect::Disconnect]
        );
        assert!(matches!(h.m.snapshot().call, CallView::Ended { .. }));
        assert_eq!(h.m.snapshot().conn, ConnState::Sleeping);
        // Meldungen der abgebrochenen Verbindung zählen nicht mehr.
        assert_ne!(h.m.generation(), old);
        let stale = Input::Disconnected {
            generation: old,
            stop: None,
        };
        assert_eq!(h.m.handle(stale, h.at(110)), vec![]);
        assert_eq!(
            h.m.handle(Input::Connected { generation: old }, h.at(111)),
            vec![]
        );
        assert_eq!(h.m.snapshot().conn, ConnState::Sleeping);
        assert_eq!(h.tick(120_000, 0), vec![]);
        // Aufwachen verbindet sofort neu.
        let e = h.m.handle(Input::Wake, h.at(120_100));
        assert!(matches!(e[..], [Effect::Connect { .. }]), "{e:?}");
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
    }

    #[test]
    fn sleep_while_accepting_abandons_accept() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        let e = h.m.handle(Input::Sleep, h.at(20));
        assert_eq!(e, vec![Effect::HideOverlay, Effect::Disconnect]);
        assert!(matches!(h.m.snapshot().call, CallView::Ended { .. }));
        // Kommt die Annahme doch noch durch, wird per REST aufgelegt, ohne Audio.
        let e = h.m.handle(res(ID, AcceptOutcome::Ok), h.at(30));
        assert_eq!(e, vec![Effect::SendHangupRest(ID.into())]);
    }

    #[test]
    fn sleep_drops_ringing() {
        let mut h = H::new();
        h.ringing(ID, 0);
        let e = h.m.handle(Input::Sleep, h.at(10));
        assert_eq!(
            e,
            vec![
                Effect::HideOverlay,
                Effect::StopRingtone,
                Effect::Disconnect
            ]
        );
        assert_eq!(h.m.snapshot().call, CallView::Idle);
    }

    #[test]
    fn set_paired_ends_unpaired() {
        let mut m = Machine::unpaired();
        let t0 = Instant::now();
        m.handle(
            Input::Tick {
                now_utc: Utc::now(),
            },
            t0,
        );
        assert_eq!(m.snapshot().conn, ConnState::Unpaired);
        m.set_paired();
        assert_eq!(m.snapshot().conn, ConnState::Connecting);
        // Auch nach einem Abbruch und dem nächsten Versuch nicht wieder „nicht gekoppelt“.
        m.handle(
            Input::Disconnected {
                generation: m.generation(),
                stop: None,
            },
            t0,
        );
        m.handle(
            Input::Tick {
                now_utc: Utc::now(),
            },
            t0 + Duration::from_secs(5),
        );
        assert_eq!(m.snapshot().conn, ConnState::Connecting);
    }

    #[test]
    fn late_accept_failure_after_cancel_is_quiet() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::UserAccept { via_key: false }, h.at(10));
        h.cancel(ID, CancelWhy::Declined, 15);
        let e = h.m.handle(res(ID, AcceptOutcome::Gone), h.at(20));
        assert_eq!(e, vec![]);
    }

    #[test]
    fn wake_reconnects_immediately() {
        let mut h = H::new();
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(0),
        );
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(0),
        );
        assert_eq!(h.m.handle(Input::Sleep, h.at(10)), vec![Effect::Disconnect]);
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(11),
        );
        assert_eq!(h.tick(60_000, 0), vec![], "no reconnect while asleep");
        // Einschlafen und Aufwachen erhöhen die Generation je einmal.
        assert_eq!(
            h.m.handle(Input::Wake, h.at(61_000)),
            vec![Effect::Connect { generation: 2 }]
        );
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
        // Der Backoff beginnt nach dem Aufwachen wieder bei 1 s.
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: None,
            },
            h.at(61_100),
        );
        let ConnState::Backoff { retry_in } = h.m.snapshot().conn else {
            panic!()
        };
        assert!(retry_in <= Duration::from_millis(1200));
    }

    #[test]
    fn wake_does_not_revive_stopped_connection() {
        let mut h = H::new();
        h.m.handle(
            Input::Disconnected {
                generation: h.m.generation(),
                stop: Some(StopReason::Removed),
            },
            h.at(0),
        );
        assert_eq!(h.m.handle(Input::Wake, h.at(10)), vec![]);
    }

    #[test]
    fn ringing_ignored_in_call() {
        let mut h = H::new();
        h.accept_ok();
        assert_eq!(h.ringing("other", 100), vec![]);
        assert!(matches!(h.m.snapshot().call, CallView::InCall { .. }));
        assert_eq!(h.cancel("other", CancelWhy::Timeout, 110), vec![]);
    }

    #[test]
    fn ringing_after_ended_works() {
        let mut h = H::new();
        h.accept_ok();
        h.m.handle(Input::AudioClosed, h.at(50));
        assert_eq!(
            h.ringing("next", 100),
            vec![Effect::ShowOverlay, Effect::StartRingtone]
        );
    }
    #[test]
    fn paired_reconnects_after_unauthorized() {
        let mut h = H::new();
        h.ringing(ID, 0);
        h.m.handle(Input::Unauthorized, h.at(10));
        assert_eq!(h.m.snapshot().conn, ConnState::Unauthorized);
        let g = h.m.generation();
        assert_eq!(
            h.m.handle(Input::Paired, h.at(20)),
            vec![Effect::Connect { generation: g + 1 }]
        );
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
        // Die alte Verbindung meldet sich nicht mehr.
        h.m.handle(
            Input::Disconnected {
                generation: g,
                stop: Some(StopReason::Removed),
            },
            h.at(30),
        );
        assert_eq!(h.m.snapshot().conn, ConnState::Connecting);
    }

    #[test]
    fn paired_from_unpaired_start() {
        let mut m = Machine::unpaired();
        let t0 = Instant::now();
        assert_eq!(m.snapshot().conn, ConnState::Unpaired);
        assert_eq!(
            m.handle(Input::Paired, t0),
            vec![Effect::Connect { generation: 1 }]
        );
        assert_eq!(m.snapshot().conn, ConnState::Connecting);
    }

    #[test]
    fn unpaired_disconnects_and_ends_call() {
        let mut h = H::new();
        h.accept_ok();
        let g = h.m.generation();
        assert_eq!(
            h.m.handle(Input::Unpaired, h.at(100)),
            vec![Effect::SendHangup, Effect::StopAudio, Effect::Disconnect]
        );
        let s = h.m.snapshot();
        assert_eq!(s.conn, ConnState::Unpaired);
        assert!(matches!(s.call, CallView::Ended { .. }));
        // Meldungen der alten Verbindung zählen nicht mehr, Aufwachen verbindet nicht.
        h.m.handle(Input::Connected { generation: g }, h.at(110));
        assert_eq!(h.m.snapshot().conn, ConnState::Unpaired);
        assert_eq!(h.m.handle(Input::Wake, h.at(120)), vec![]);
        assert_eq!(h.tick(60_000, 0), vec![]);
    }

    #[test]
    fn unpaired_while_ringing_hides_overlay() {
        let mut h = H::new();
        h.ringing(ID, 0);
        assert_eq!(
            h.m.handle(Input::Unpaired, h.at(10)),
            vec![
                Effect::HideOverlay,
                Effect::StopRingtone,
                Effect::Disconnect
            ]
        );
        assert_eq!(h.m.snapshot().call, CallView::Idle);
    }
}
