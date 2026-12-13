use std::time::Duration;

use cc_core::protocol::{AUDIO_HANGUP, AUDIO_PING, AudioServerMsg, audio_hello, audio_mute};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::{NetError, WS_CONNECT_TIMEOUT, connect_ws, ws_request};

const OUT_QUEUE: usize = 256;
const IN_QUEUE: usize = 256;
const KEEPALIVE: Duration = Duration::from_secs(15);
/// Der Server pingt alle 10 s; kommt 30 s lang nichts an, gilt die Verbindung als tot.
const READ_INACTIVITY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum AudioIn {
    Frame(Vec<u8>),
    Msg(AudioServerMsg),
    Closed,
}

/// Sendeseite. Die Aufrufe blockieren nie. Ein Audio-Frame geht verloren, wenn seine
/// Warteschlange voll ist; Steuerung (stumm, auflegen) hat eine eigene Warteschlange
/// und wird vor Frames geschrieben.
#[derive(Debug, Clone)]
pub struct AudioTx {
    frames: mpsc::Sender<Message>,
    control: mpsc::UnboundedSender<Message>,
}

impl AudioTx {
    fn push_control(&self, m: Message) -> Result<(), NetError> {
        self.control
            .send(m)
            .map_err(|e| NetError::Io(e.to_string()))
    }

    pub fn send_frame(&self, opus: &[u8]) -> Result<(), NetError> {
        self.frames
            .try_send(Message::binary(opus.to_vec()))
            .map_err(|e| NetError::Io(e.to_string()))
    }

    pub fn send_mute(&self, on: bool) -> Result<(), NetError> {
        self.push_control(Message::text(audio_mute(on)))
    }

    pub fn send_hangup(&self) -> Result<(), NetError> {
        self.push_control(Message::text(AUDIO_HANGUP))
    }
}

#[derive(Debug)]
pub struct AudioRx {
    rx: mpsc::Receiver<AudioIn>,
}

impl AudioRx {
    /// Nach `Closed` liefert jeder weitere Aufruf wieder `Closed`.
    pub async fn recv(&mut self) -> AudioIn {
        self.rx.recv().await.unwrap_or(AudioIn::Closed)
    }
}

pub async fn connect_audio(
    base: Url,
    token: String,
    call_id: &str,
) -> Result<(AudioTx, AudioRx), NetError> {
    let path = format!("/api/v1/devices/me/calls/{call_id}/audio");
    let req = ws_request(&base, &path, &token)?;
    let ws = connect_ws(req).await?;
    let (mut sink, mut stream) = ws.split();
    match tokio::time::timeout(WS_CONNECT_TIMEOUT, sink.send(Message::text(audio_hello()))).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(NetError::Io(e.to_string())),
        Err(_) => return Err(NetError::Io("timeout".into())),
    }

    let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUT_QUEUE);
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Message>();
    let (in_tx, in_rx) = mpsc::channel::<AudioIn>(IN_QUEUE);

    // Schreiben: Frames und Steuerung, dazu ein Ping als Keepalive.
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(KEEPALIVE);
        tick.tick().await;
        loop {
            let msg = tokio::select! {
                biased;
                c = ctl_rx.recv() => match c {
                    Some(c) => c,
                    None => break,
                },
                m = out_rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
                _ = tick.tick() => Message::text(AUDIO_PING),
            };
            if sink.send(msg).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });

    // Lesen: Binär sind Opus-Frames, Text ist Steuerung.
    tokio::spawn(async move {
        // Jede empfangene Nachricht, auch ein Ping, verlängert die Frist.
        while let Ok(Some(msg)) = tokio::time::timeout(READ_INACTIVITY, stream.next()).await {
            let item = match msg {
                Ok(Message::Binary(b)) => AudioIn::Frame(b),
                Ok(Message::Text(t)) => AudioIn::Msg(AudioServerMsg::parse(&t)),
                Ok(Message::Close(_)) | Err(_) => break,
                Ok(_) => continue,
            };
            if in_tx.send(item).await.is_err() {
                return;
            }
        }
        let _ = in_tx.send(AudioIn::Closed).await;
    });

    Ok((
        AudioTx {
            frames: out_tx,
            control: ctl_tx,
        },
        AudioRx { rx: in_rx },
    ))
}
