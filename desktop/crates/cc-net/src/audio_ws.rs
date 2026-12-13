use std::time::Duration;

use cc_core::protocol::{AUDIO_HANGUP, AUDIO_PING, AudioServerMsg, audio_hello, audio_mute};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::{NetError, map_ws_error, ws_request};

const OUT_QUEUE: usize = 256;
const IN_QUEUE: usize = 256;
const KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub enum AudioIn {
    Frame(Vec<u8>),
    Msg(AudioServerMsg),
    Closed,
}

/// Sendeseite. Die Aufrufe blockieren nie; ist die Warteschlange voll oder die
/// Verbindung weg, geben sie einen Fehler zurück (ein Audio-Frame geht dann verloren).
#[derive(Debug, Clone)]
pub struct AudioTx {
    tx: mpsc::Sender<Message>,
}

impl AudioTx {
    fn push(&self, m: Message) -> Result<(), NetError> {
        self.tx.try_send(m).map_err(|e| NetError::Io(e.to_string()))
    }

    pub fn send_frame(&self, opus: &[u8]) -> Result<(), NetError> {
        self.push(Message::binary(opus.to_vec()))
    }

    pub fn send_mute(&self, on: bool) -> Result<(), NetError> {
        self.push(Message::text(audio_mute(on)))
    }

    pub fn send_hangup(&self) -> Result<(), NetError> {
        self.push(Message::text(AUDIO_HANGUP))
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
    let (ws, _) = connect_async(req).await.map_err(map_ws_error)?;
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::text(audio_hello()))
        .await
        .map_err(|e| NetError::Io(e.to_string()))?;

    let (out_tx, mut out_rx) = mpsc::channel::<Message>(OUT_QUEUE);
    let (in_tx, in_rx) = mpsc::channel::<AudioIn>(IN_QUEUE);

    // Schreiben: Frames und Steuerung, dazu ein Ping als Keepalive.
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(KEEPALIVE);
        tick.tick().await;
        loop {
            let msg = tokio::select! {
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
        while let Some(msg) = stream.next().await {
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

    Ok((AudioTx { tx: out_tx }, AudioRx { rx: in_rx }))
}
