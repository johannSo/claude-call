//! Gesprächs-Pipeline zwischen Audiogeräten und Netz.
//!
//! Aufnahme: Mikrofon → Mono/48 kHz → 10-ms-Blöcke → APM → 20-ms-Frames → Opus → `tx`.
//! Wiedergabe: `rx` → Jitter-Buffer → Opus oder PLC → APM (Referenz) → Geräterate → Lautsprecher.
//!
//! Die Geräte-Callbacks schieben nur Samples durch lock-freie Ringpuffer. Alles andere
//! erledigt ein eigener Verarbeitungs-Thread, der alle 5 ms aufwacht.
//!
//! **Takt und Drift.** Die Wiedergabe richtet sich nach dem Ausgabegerät: Der Thread
//! dekodiert nur so viel, dass im Ausgabe-Ringpuffer etwa [`PLAYBACK_TARGET_MS`] liegen,
//! bei Geräten mit großen Perioden (Bluetooth) eine Periode plus 20 ms. Der Ringpuffer
//! wächst deshalb nie über dieses Ziel plus einen Frame (Latenz begrenzt). Läuft er leer,
//! füllt der Callback mit Stille auf. Den Unterschied zwischen der Uhr des Servers und
//! der des Geräts fängt der Jitter-Buffer auf: Er verwirft das älteste Paket, wenn er
//! über sein Maximum wächst, und verschleiert, wenn er leerläuft. Die Aufnahme läuft im
//! Takt des Mikrofons; jeder volle 20-ms-Frame geht sofort raus.
//!
//! **Verzögerung für die Echo-Unterdrückung.** Geschätzt als Füllstand des
//! Ausgabe-Ringpuffers plus [`DEVICE_LATENCY_MS`] für die Puffer von Gerät und
//! Soundserver auf beiden Seiten. AEC3 schätzt die genaue Verzögerung selbst; der Wert
//! ist nur ein Startpunkt.
//!
//! **Neuöffnen.** Meldet ein Stream einen Fehler, der ihn beendet, werden beide Streams
//! geschlossen und nach [`REOPEN_DELAY`] mit dem dann aktuellen Standardgerät neu
//! geöffnet, höchstens [`MAX_REOPENS`]-mal pro [`REOPEN_WINDOW`]. Ist das Budget
//! verbraucht, wartet die Pipeline, bis die älteste Neuöffnung aus dem Fenster fällt,
//! und versucht es dann wieder; solange meldet [`CallPipeline::is_failed`] `true`.
//! Opus und APM bleiben erhalten, das Gespräch läuft weiter. Was während der Lücke im
//! Jitter-Buffer und in den Aufnahmepuffern lag, wird verworfen.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::{TryRecvError, TrySendError};

use crate::AudioError;
use crate::apm::{Apm, BLOCK};
use crate::codec::{Decoder, Encoder, FRAME, RATE};
use crate::device::{AudioBackend, ErrorCallback, StreamInfo};
use crate::jitter::{JitterBuffer, Popped};
use crate::resample::Resampler;

/// So oft wacht der Verarbeitungs-Thread auf.
const TICK: Duration = Duration::from_millis(5);
/// So viel Audio soll im Ausgabe-Ringpuffer liegen.
pub const PLAYBACK_TARGET_MS: u32 = 40;
/// Geschätzte Latenz von Gerät und Soundserver (Ausgabe und Aufnahme zusammen).
pub const DEVICE_LATENCY_MS: u32 = 40;
/// Wartezeit vor dem Neuöffnen nach einem Stream-Fehler.
pub const REOPEN_DELAY: Duration = Duration::from_millis(300);
/// Zeitfenster für die Begrenzung des Neuöffnens.
pub const REOPEN_WINDOW: Duration = Duration::from_secs(60);
/// Höchstens so oft wird im Zeitfenster neu geöffnet.
pub const MAX_REOPENS: usize = 5;
/// Größe der Ringpuffer in Samples: 1 s bei 48 kHz Stereo.
const RING_SAMPLES: usize = 96_000;
/// Höchstens so viele 20-ms-Frames werden pro Takt für die Wiedergabe dekodiert.
const MAX_DECODE_PER_STEP: usize = 10;
/// Mindestabstand zwischen zwei gleichen Warnungen im Log.
const LOG_INTERVAL: Duration = Duration::from_secs(5);

/// Zwischen den Handles der Pipeline, dem Thread und den Fehler-Callbacks geteilt.
#[derive(Default)]
struct Shared {
    muted: AtomicBool,
    stop_playback: AtomicBool,
    stop: AtomicBool,
    failed: AtomicBool,
    stream_error: AtomicBool,
    /// Nummer der gerade offenen Streams; Fehler älterer Streams zählen nicht.
    generation: AtomicU64,
}

/// Begrenzt wiederkehrende Warnungen auf eine pro [`LOG_INTERVAL`].
#[derive(Default)]
struct Throttle {
    last: Option<Instant>,
    suppressed: u32,
}

impl Throttle {
    /// `Some(unterdrückt)`, wenn jetzt geloggt werden darf.
    fn ready(&mut self) -> Option<u32> {
        let now = Instant::now();
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < LOG_INTERVAL)
        {
            self.suppressed += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

macro_rules! warn_throttled {
    ($throttle:expr, $($arg:tt)+) => {
        if let Some(n) = $throttle.ready() {
            tracing::warn!(suppressed = n, $($arg)+);
        }
    };
}

/// Offene Aufnahme: Ringpuffer vom Mikrofon-Callback und Wandlung auf 48 kHz mono.
struct Capture {
    cons: HeapCons<f32>,
    resampler: Resampler,
}

/// Offene Wiedergabe: Ringpuffer zum Lautsprecher-Callback und Wandlung auf die Geräterate.
struct Playback {
    prod: HeapProd<f32>,
    resampler: Resampler,
    info: StreamInfo,
    /// Größe des letzten Callback-Puffers in Samples, vom Callback geschrieben.
    period: Arc<AtomicUsize>,
    /// Bitte an den Callback, den Ringpuffer zu leeren (`stop_playback`).
    flush: Arc<AtomicBool>,
}

impl Playback {
    fn samples_to_ms(&self, samples: usize) -> u32 {
        let frames = samples / usize::from(self.info.channels);
        (frames as u64 * 1_000 / u64::from(self.info.rate)) as u32
    }

    /// Gepufferte Wiedergabe in Millisekunden.
    fn fill_ms(&self) -> u32 {
        self.samples_to_ms(self.prod.occupied_len())
    }

    /// Bis zu diesem Füllstand wird dekodiert: das Ziel, bei großen Geräteperioden mehr.
    fn target_ms(&self) -> u32 {
        let period = self.samples_to_ms(self.period.load(Ordering::Relaxed));
        PLAYBACK_TARGET_MS.max(period + 20)
    }
}

#[derive(Default)]
struct Throttles {
    resample: Throttle,
    apm: Throttle,
    encode: Throttle,
    send_full: Throttle,
    overflow: Throttle,
}

/// Die eigentliche Verarbeitung, ohne Thread. Der Thread ruft [`step`](Self::step) im
/// Takt; Tests rufen es mit eigener Uhr.
struct Engine<B> {
    backend: B,
    shared: Arc<Shared>,
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
    tx_closed: bool,
    rx_closed: bool,
    /// Laufende Nummer der empfangenen Pakete für den Jitter-Buffer.
    seq: u64,
    jitter: JitterBuffer,
    encoder: Encoder,
    decoder: Decoder,
    /// `None`, wenn die APM nicht angelegt werden konnte: dann ohne Echo-Unterdrückung.
    apm: Option<Apm>,
    capture: Option<Capture>,
    playback: Option<Playback>,
    /// Aufnahme mit 48 kHz mono, noch kein ganzer 10-ms-Block.
    cap_mono: Vec<f32>,
    /// Bearbeitete Aufnahme, noch kein ganzer 20-ms-Frame.
    cap_frame: Vec<f32>,
    /// Dekodierte Wiedergabe, noch kein ganzer 10-ms-Block.
    render: Vec<f32>,
    scratch: Vec<f32>,
    reopen_at: Option<Instant>,
    /// Zeitpunkte der Neuöffnungen im laufenden Fenster.
    reopens: VecDeque<Instant>,
    log: Throttles,
}

impl<B: AudioBackend> Engine<B> {
    fn new(
        backend: B,
        shared: Arc<Shared>,
        tx: mpsc::Sender<Vec<u8>>,
        rx: mpsc::Receiver<Vec<u8>>,
    ) -> Result<Self, AudioError> {
        let apm = Apm::new(RATE)
            .inspect_err(|e| tracing::error!("ohne Echo-Unterdrückung: {e}"))
            .ok();
        Ok(Self {
            backend,
            shared,
            tx,
            rx,
            tx_closed: false,
            rx_closed: false,
            seq: 0,
            jitter: JitterBuffer::default(),
            encoder: Encoder::new()?,
            decoder: Decoder::new()?,
            apm,
            capture: None,
            playback: None,
            cap_mono: Vec::new(),
            cap_frame: Vec::new(),
            render: Vec::new(),
            scratch: Vec::new(),
            reopen_at: None,
            reopens: VecDeque::new(),
            log: Throttles::default(),
        })
    }

    /// Erstes Öffnen. Scheitert es, greift dieselbe Regel wie bei einem Stream-Fehler.
    fn open_initial(&mut self, now: Instant) {
        if let Err(e) = self.open_streams() {
            tracing::warn!("Audiogeräte lassen sich nicht öffnen: {e}");
            self.schedule_reopen(now);
        }
    }

    /// Ein Verarbeitungsschritt: Steuerung, Neuöffnen, Aufnahme, Wiedergabe.
    fn step(&mut self, now: Instant) {
        if self.shared.stop_playback.swap(false, Ordering::SeqCst) {
            self.jitter.stop_playback();
            self.render.clear();
            if let Some(pb) = &self.playback {
                pb.flush.store(true, Ordering::Release);
            }
        }
        if self.shared.stream_error.swap(false, Ordering::SeqCst) && self.reopen_at.is_none() {
            tracing::warn!("Audio-Stream gestört, öffne neu");
            self.close_streams();
            self.schedule_reopen(now);
        }
        if self.reopen_at.is_some_and(|at| now >= at) {
            self.reopen(now);
        }
        self.capture_step();
        self.receive();
        self.playback_step();
    }

    fn open_streams(&mut self) -> Result<(), AudioError> {
        self.close_streams();
        let generation = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;

        let (mut cap_prod, cap_cons) = HeapRb::<f32>::new(RING_SAMPLES).split();
        let input = Box::new(move |data: &[f32]| {
            // Nur ganze Blöcke, damit die Kanäle nicht verrutschen.
            if cap_prod.vacant_len() >= data.len() {
                cap_prod.push_slice(data);
            }
        });
        let on_err = self.error_callback(generation);
        let in_info = self.backend.open_input(input, on_err)?;

        let (play_prod, mut play_cons) = HeapRb::<f32>::new(RING_SAMPLES).split();
        let period = Arc::new(AtomicUsize::new(0));
        let cb_period = Arc::clone(&period);
        let flush = Arc::new(AtomicBool::new(false));
        let cb_flush = Arc::clone(&flush);
        let output = Box::new(move |out: &mut [f32]| {
            cb_period.store(out.len(), Ordering::Relaxed);
            // Nur der Callback darf den Ringpuffer leeren; er ist der Konsument.
            if cb_flush.swap(false, Ordering::AcqRel) {
                play_cons.clear();
            }
            let n = play_cons.pop_slice(out);
            out[n..].fill(0.0);
        });
        let on_err = self.error_callback(generation);
        let out_info = match self.backend.open_output(output, on_err) {
            Ok(info) => info,
            Err(e) => {
                self.backend.close();
                return Err(e);
            }
        };

        let resamplers = Resampler::new(in_info.rate, RATE, usize::from(in_info.channels))
            .and_then(|cap| Ok((cap, Resampler::new(RATE, out_info.rate, 1)?)));
        let (cap_rs, play_rs) = match resamplers {
            Ok(r) if out_info.channels > 0 => r,
            Ok(_) => {
                self.backend.close();
                return Err(AudioError::Device("Ausgabe ohne Kanäle".into()));
            }
            Err(e) => {
                self.backend.close();
                return Err(e);
            }
        };
        tracing::info!(
            "Audio offen: Aufnahme {} Hz × {}, Wiedergabe {} Hz × {}",
            in_info.rate,
            in_info.channels,
            out_info.rate,
            out_info.channels
        );
        self.capture = Some(Capture {
            cons: cap_cons,
            resampler: cap_rs,
        });
        self.playback = Some(Playback {
            prod: play_prod,
            resampler: play_rs,
            info: out_info,
            period,
            flush,
        });
        Ok(())
    }

    fn error_callback(&self, generation: u64) -> ErrorCallback {
        let shared = Arc::clone(&self.shared);
        Box::new(move || {
            if shared.generation.load(Ordering::SeqCst) == generation {
                shared.stream_error.store(true, Ordering::SeqCst);
            }
        })
    }

    fn close_streams(&mut self) {
        // Erst die Generation weiterzählen, damit späte Fehler der alten Streams nicht zählen.
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.backend.close();
        self.capture = None;
        self.playback = None;
        self.cap_mono.clear();
        self.cap_frame.clear();
        self.render.clear();
    }

    fn schedule_reopen(&mut self, now: Instant) {
        while self
            .reopens
            .front()
            .is_some_and(|t| now.duration_since(*t) >= REOPEN_WINDOW)
        {
            self.reopens.pop_front();
        }
        let mut at = now + REOPEN_DELAY;
        if self.reopens.len() >= MAX_REOPENS
            && let Some(&oldest) = self.reopens.front()
        {
            at = at.max(oldest + REOPEN_WINDOW);
            if !self.shared.failed.swap(true, Ordering::SeqCst) {
                tracing::error!(
                    "Audiogeräte {MAX_REOPENS}-mal in {} s neu geöffnet, warte {} s",
                    REOPEN_WINDOW.as_secs(),
                    at.duration_since(now).as_secs()
                );
            }
        }
        self.reopen_at = Some(at);
    }

    fn reopen(&mut self, now: Instant) {
        self.reopen_at = None;
        self.reopens.push_back(now);
        // Was während der Störung ankam, ist veraltet.
        self.shared.stream_error.store(false, Ordering::SeqCst);
        match self.open_streams() {
            Ok(()) => {
                tracing::info!("Audiogeräte neu geöffnet");
                // Was während der Lücke ankam, ist veraltet: wieder mit dem Vorpuffer beginnen.
                self.jitter.stop_playback();
                self.shared.failed.store(false, Ordering::SeqCst);
            }
            Err(e) => {
                tracing::warn!("Neuöffnen gescheitert: {e}");
                self.schedule_reopen(now);
            }
        }
    }

    /// Hinweis für die Echo-Unterdrückung, siehe Moduldoku.
    fn delay_ms(&self) -> i32 {
        let ring = self.playback.as_ref().map_or(0, Playback::fill_ms);
        (ring + DEVICE_LATENCY_MS) as i32
    }

    fn capture_step(&mut self) {
        let Some(cap) = self.capture.as_mut() else {
            return;
        };
        self.scratch.resize(cap.cons.occupied_len(), 0.0);
        let n = cap.cons.pop_slice(&mut self.scratch);
        self.scratch.truncate(n);
        if self.scratch.is_empty() {
            return;
        }
        match cap.resampler.process(&self.scratch) {
            Ok(mono) => self.cap_mono.extend_from_slice(&mono),
            Err(e) => warn_throttled!(self.log.resample, "Aufnahme: {e}"),
        }

        let delay = self.delay_ms();
        let (blocks, _) = self.cap_mono.as_chunks::<BLOCK>();
        let used = blocks.len() * BLOCK;
        for chunk in blocks {
            let mut block = *chunk;
            if let Some(apm) = self.apm.as_mut() {
                apm.set_delay_ms(delay);
                if let Err(e) = apm.process_capture(&mut block) {
                    warn_throttled!(self.log.apm, "Aufnahme: {e}");
                }
            }
            self.cap_frame.extend_from_slice(&block);
        }
        self.cap_mono.drain(..used);

        let muted = self.shared.muted.load(Ordering::SeqCst);
        let (frames, _) = self.cap_frame.as_chunks::<FRAME>();
        let used = frames.len() * FRAME;
        let mut packets = Vec::new();
        for chunk in frames {
            let frame = if muted { [0.0; FRAME] } else { *chunk };
            let pkt = self.encoder.encode(&frame);
            if pkt.is_empty() {
                warn_throttled!(self.log.encode, "Opus: Frame nicht kodiert");
                continue;
            }
            packets.push(pkt);
        }
        self.cap_frame.drain(..used);
        for pkt in packets {
            self.send(pkt);
        }
    }

    fn send(&mut self, pkt: Vec<u8>) {
        if self.tx_closed {
            return;
        }
        match self.tx.try_send(pkt) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                warn_throttled!(self.log.send_full, "Netz kommt nicht nach, Frame verworfen")
            }
            Err(TrySendError::Closed(_)) => {
                tracing::debug!("Sendekanal geschlossen");
                self.tx_closed = true;
            }
        }
    }

    /// Holt alles Empfangene in den Jitter-Buffer.
    fn receive(&mut self) {
        while !self.rx_closed {
            match self.rx.try_recv() {
                Ok(pkt) => {
                    self.seq += 1;
                    self.jitter.push(self.seq, pkt);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    tracing::debug!("Empfangskanal geschlossen");
                    self.rx_closed = true;
                }
            }
        }
    }

    fn playback_step(&mut self) {
        for _ in 0..MAX_DECODE_PER_STEP {
            let Some(pb) = self.playback.as_ref() else {
                return;
            };
            if pb.fill_ms() >= pb.target_ms() {
                return;
            }
            self.play_one_frame();
        }
    }

    /// Ein 20-ms-Takt: Jitter-Buffer → Opus → APM → Geräterate → Ringpuffer.
    fn play_one_frame(&mut self) {
        let pcm = match self.jitter.pop() {
            Popped::Packet(p) => self.decoder.decode(&p),
            Popped::Conceal => self.decoder.conceal(),
            Popped::Silence => vec![0.0; FRAME],
        };
        self.render.extend_from_slice(&pcm);

        let mut processed = Vec::with_capacity(self.render.len());
        let (blocks, _) = self.render.as_chunks::<BLOCK>();
        let used = blocks.len() * BLOCK;
        for chunk in blocks {
            let mut block = *chunk;
            if let Some(apm) = self.apm.as_mut()
                && let Err(e) = apm.process_render(&mut block)
            {
                warn_throttled!(self.log.apm, "Wiedergabe: {e}");
            }
            processed.extend_from_slice(&block);
        }
        self.render.drain(..used);

        let Some(pb) = self.playback.as_mut() else {
            return;
        };
        let mono = match pb.resampler.process(&processed) {
            Ok(m) => m,
            Err(e) => {
                warn_throttled!(self.log.resample, "Wiedergabe: {e}");
                return;
            }
        };
        let ch = usize::from(pb.info.channels);
        self.scratch.clear();
        self.scratch
            .extend(mono.iter().flat_map(|&s| std::iter::repeat_n(s, ch)));
        let pushed = pb.prod.push_slice(&self.scratch);
        if pushed < self.scratch.len() {
            warn_throttled!(self.log.overflow, "Wiedergabepuffer voll");
        }
    }
}

/// Ein laufendes Gespräch: Aufnahme zum Netz, Wiedergabe vom Netz.
///
/// `tx` bekommt die Opus-Frames für den Server, `rx` liefert die vom Server. Die
/// Pipeline läuft in einem eigenen Thread, bis [`stop`](Self::stop) gerufen oder sie
/// verworfen wird.
pub struct CallPipeline {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl CallPipeline {
    pub fn start<B: AudioBackend + 'static>(
        backend: B,
        tx: mpsc::Sender<Vec<u8>>,
        rx: mpsc::Receiver<Vec<u8>>,
    ) -> CallPipeline {
        let shared = Arc::new(Shared::default());
        let mut engine = match Engine::new(backend, Arc::clone(&shared), tx, rx) {
            Ok(e) => e,
            Err(e) => {
                tracing::error!("Audio-Pipeline lässt sich nicht anlegen: {e}");
                shared.failed.store(true, Ordering::SeqCst);
                return CallPipeline {
                    shared,
                    thread: None,
                };
            }
        };
        let thread_shared = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("cc-audio".into())
            .spawn(move || {
                engine.open_initial(Instant::now());
                while !thread_shared.stop.load(Ordering::SeqCst) {
                    engine.step(Instant::now());
                    std::thread::park_timeout(TICK);
                }
                engine.close_streams();
            });
        let thread = match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::error!("Audio-Thread lässt sich nicht starten: {e}");
                shared.failed.store(true, Ordering::SeqCst);
                None
            }
        };
        CallPipeline { shared, thread }
    }

    /// Stumm: Statt des Mikrofons gehen Stille-Frames raus.
    pub fn set_muted(&self, on: bool) {
        self.shared.muted.store(on, Ordering::SeqCst);
    }

    /// Verwirft die gepufferte Wiedergabe (Server-Nachricht `stop_playback`).
    pub fn stop_playback(&self) {
        self.shared.stop_playback.store(true, Ordering::SeqCst);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }

    /// `true`, solange das Gespräch kein Audio hat und die Pipeline auf das nächste
    /// Fenster für das Neuöffnen wartet (siehe Moduldoku). Wird nach einem gelungenen
    /// Neuöffnen wieder `false`; nur wenn die Pipeline gar nicht angelegt werden konnte,
    /// bleibt es dauerhaft `true`.
    pub fn is_failed(&self) -> bool {
        self.shared.failed.load(Ordering::SeqCst)
    }

    /// Hält die Pipeline an und schließt die Geräte. Mehrfacher Aufruf schadet nicht.
    ///
    /// Blockiert, bis der Verarbeitungs-Thread beendet ist (meist wenige Millisekunden,
    /// das Schließen der Geräte kann länger dauern). Aus async-Code daher in
    /// `tokio::task::spawn_blocking` aufrufen. Das gilt auch fürs Verwerfen, denn `Drop`
    /// ruft `stop`.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            if t.join().is_err() {
                tracing::error!("Audio-Thread ist abgestürzt");
            }
        }
    }
}

impl Drop for CallPipeline {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::*;
    use crate::codec::{Decoder, Encoder, FRAME, RATE};
    use crate::device::{FakeBackend, StreamInfo};

    /// Gerät wie ein typischer Laptop: 44,1 kHz Stereo hinein, 48 kHz Stereo hinaus.
    const MIC: StreamInfo = StreamInfo {
        rate: 44_100,
        channels: 2,
    };
    const SPEAKER: StreamInfo = StreamInfo {
        rate: 48_000,
        channels: 2,
    };

    /// Treibt die Pipeline ohne Thread und mit eigener Uhr.
    struct Harness {
        engine: Engine<FakeBackend>,
        fake: FakeBackend,
        shared: Arc<Shared>,
        sent: mpsc::Receiver<Vec<u8>>,
        incoming: mpsc::Sender<Vec<u8>>,
        now: Instant,
    }

    impl Harness {
        fn new() -> Self {
            let fake = FakeBackend::new(MIC, SPEAKER);
            let shared = Arc::new(Shared::default());
            let (tx, sent) = mpsc::channel(1000);
            let (incoming, rx) = mpsc::channel(1000);
            let now = Instant::now();
            let mut engine = Engine::new(fake.clone(), Arc::clone(&shared), tx, rx).unwrap();
            engine.open_initial(now);
            Self {
                engine,
                fake,
                shared,
                sent,
                incoming,
                now,
            }
        }

        fn advance(&mut self, d: Duration) {
            self.now += d;
            self.engine.step(self.now);
        }

        /// Gibt `ms` Millisekunden Mikrofonsignal in 10-ms-Häppchen hinein.
        fn speak(&mut self, ms: usize, signal: &mut impl FnMut() -> f32) {
            let per_10ms = MIC.rate as usize / 100;
            for _ in 0..ms / 10 {
                let mut buf = Vec::with_capacity(per_10ms * 2);
                for _ in 0..per_10ms {
                    let s = signal();
                    buf.push(s);
                    buf.push(s);
                }
                assert!(self.fake.feed_input(&buf), "Eingabe nicht offen");
                self.advance(Duration::from_millis(10));
            }
        }

        fn drain_sent(&mut self) -> Vec<Vec<u8>> {
            let mut out = Vec::new();
            while let Ok(p) = self.sent.try_recv() {
                out.push(p);
            }
            out
        }
    }

    /// Sprachähnliches Signal: zwei Töne mit wechselnder Lautstärke.
    fn voice() -> impl FnMut() -> f32 {
        let mut n = 0u64;
        move || {
            n += 1;
            let t = n as f32 / MIC.rate as f32;
            let env = 0.5 + 0.5 * (TAU * 3.0 * t).sin();
            0.3 * env * ((TAU * 220.0 * t).sin() + 0.5 * (TAU * 1_300.0 * t).sin())
        }
    }

    fn rms(x: &[f32]) -> f32 {
        if x.is_empty() {
            return 0.0;
        }
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn decode_all(pkts: &[Vec<u8>]) -> Vec<f32> {
        let mut dec = Decoder::new().unwrap();
        pkts.iter().flat_map(|p| dec.decode(p)).collect()
    }

    #[test]
    fn capture_produces_opus_frames_every_20ms() {
        let mut h = Harness::new();
        h.speak(1_000, &mut voice());
        let sent = h.drain_sent();
        assert!(
            (49..=51).contains(&sent.len()),
            "{} Frames statt 50 ± 1",
            sent.len()
        );
        assert!(sent.iter().all(|p| !p.is_empty()));
        // Nach dem Einschwingen kommt das Signal auch an.
        let pcm = decode_all(&sent);
        assert!(
            rms(&pcm[pcm.len() / 2..]) > 0.01,
            "kein Signal im Opus-Strom"
        );
    }

    #[test]
    fn muted_sends_silence() {
        let mut h = Harness::new();
        h.shared.muted.store(true, Ordering::SeqCst);
        h.speak(1_000, &mut voice());
        let sent = h.drain_sent();
        assert!(
            sent.len() >= 49,
            "auch stumm gehen Frames raus: {}",
            sent.len()
        );
        assert!(sent.iter().all(|p| !p.is_empty()));
        let pcm = decode_all(&sent);
        assert!(rms(&pcm) < 1e-4, "stumm, aber RMS {}", rms(&pcm));
    }

    #[test]
    fn playback_decodes_into_output() {
        let mut h = Harness::new();
        let mut enc = Encoder::new().unwrap();
        let mut n = 0u64;
        let mut mic = voice();
        let out_frames = SPEAKER.rate as usize / 50;
        for _ in 0..50 {
            let mut frame = [0.0f32; FRAME];
            for s in frame.iter_mut() {
                n += 1;
                *s = 0.5 * (TAU * 440.0 * n as f32 / RATE as f32).sin();
            }
            h.incoming.try_send(enc.encode(&frame)).unwrap();
            // Das Mikrofon läuft mit, wie im echten Gespräch.
            let mic_buf: Vec<f32> = (0..MIC.rate as usize / 50)
                .flat_map(|_| {
                    let s = mic();
                    [s, s]
                })
                .collect();
            h.fake.feed_input(&mic_buf);
            h.advance(Duration::from_millis(20));
            h.fake.pull_output(out_frames);
        }
        let out = h.fake.recorded();
        assert_eq!(out.len(), 50 * out_frames * 2);
        // Stereo: beide Kanäle gleich.
        assert!(out.chunks(2).all(|f| f[0] == f[1]));
        let second_half = &out[out.len() / 2..];
        assert!(
            rms(second_half) > 0.1,
            "Wiedergabe zu leise: {}",
            rms(second_half)
        );
    }

    #[test]
    fn playback_ring_stays_bounded() {
        let mut h = Harness::new();
        let mut enc = Encoder::new().unwrap();
        let frames_10ms = SPEAKER.rate as usize / 100;
        let ms_in_ring = |h: &Harness| {
            let pb = h.engine.playback.as_ref().unwrap();
            pb.fill_ms()
        };
        // Der Server schickt viel zu viel; die Wiedergabe richtet sich nach dem Gerät.
        for _ in 0..100 {
            for _ in 0..3 {
                let _ = h.incoming.try_send(enc.encode(&[0.1; FRAME]));
            }
            h.advance(Duration::from_millis(10));
            assert!(
                ms_in_ring(&h) <= PLAYBACK_TARGET_MS + 25,
                "{}",
                ms_in_ring(&h)
            );
            h.fake.pull_output(frames_10ms);
        }
        // Große Geräteperiode (100 ms): Das Ziel wächst mit, bleibt aber begrenzt.
        for _ in 0..20 {
            h.fake.pull_output(frames_10ms * 10);
            h.advance(Duration::from_millis(10));
            assert!(ms_in_ring(&h) >= 100, "{}", ms_in_ring(&h));
            assert!(ms_in_ring(&h) <= 145, "{}", ms_in_ring(&h));
        }
    }

    #[test]
    fn stream_error_triggers_reopen() {
        let mut h = Harness::new();
        assert_eq!((h.fake.input_opens(), h.fake.output_opens()), (1, 1));
        h.speak(200, &mut voice());
        assert!(!h.drain_sent().is_empty());

        // Bluetooth trennt: Der Ausgabestream meldet einen Fehler.
        h.fake.fail_output();
        h.advance(Duration::from_millis(10));
        assert!(
            !h.fake.is_input_open(),
            "kaputte Streams werden geschlossen"
        );
        h.advance(Duration::from_millis(200));
        assert_eq!(h.fake.input_opens(), 1, "zu früh neu geöffnet");
        h.advance(Duration::from_millis(100));
        assert_eq!((h.fake.input_opens(), h.fake.output_opens()), (2, 2));
        h.drain_sent();

        h.speak(400, &mut voice());
        let sent = h.drain_sent();
        assert!(
            sent.len() >= 18,
            "nach dem Neuöffnen nur {} Frames",
            sent.len()
        );
        assert!(!h.shared.failed.load(Ordering::SeqCst));
    }

    #[test]
    fn stale_error_after_reopen_is_ignored() {
        let mut h = Harness::new();
        // Ein alter Fehler-Callback, der nach dem Neuöffnen noch feuert, zählt nicht.
        h.fake.fail_input();
        h.fake.fail_output();
        h.advance(Duration::from_millis(10));
        h.advance(Duration::from_millis(300));
        assert_eq!(h.fake.input_opens(), 2, "zwei Fehler, ein Neuöffnen");
        h.advance(Duration::from_millis(300));
        assert_eq!(h.fake.input_opens(), 2);
    }

    #[test]
    fn reopen_rate_limited() {
        let mut h = Harness::new();
        for i in 0..5 {
            h.fake.fail_input();
            h.advance(Duration::from_millis(10));
            h.advance(Duration::from_millis(300));
            assert_eq!(h.fake.input_opens(), 2 + i, "Neuöffnen {}", i + 1);
            assert!(!h.shared.failed.load(Ordering::SeqCst));
        }
        // Der sechste Fehler in derselben Minute: warten, gestört melden.
        h.fake.fail_input();
        h.advance(Duration::from_millis(10));
        h.advance(Duration::from_millis(300));
        h.advance(Duration::from_secs(5));
        assert_eq!(h.fake.input_opens(), 6, "kein weiteres Neuöffnen");
        assert!(h.shared.failed.load(Ordering::SeqCst));
    }

    #[test]
    fn reopen_waits_for_window_instead_of_failing() {
        let mut h = Harness::new();
        let first_reopen = h.now + Duration::from_millis(310);
        for _ in 0..5 {
            h.fake.fail_input();
            h.advance(Duration::from_millis(10));
            h.advance(Duration::from_millis(300));
        }
        assert_eq!(h.fake.input_opens(), 6);
        h.fake.fail_input();
        h.advance(Duration::from_millis(10));
        assert!(h.shared.failed.load(Ordering::SeqCst), "Budget verbraucht");
        // Kurz bevor die älteste Neuöffnung aus dem Fenster fällt: noch nichts.
        let window_end = first_reopen + REOPEN_WINDOW;
        let wait = window_end - h.now - Duration::from_millis(5);
        h.advance(wait);
        assert_eq!(h.fake.input_opens(), 6);
        h.advance(Duration::from_millis(10));
        assert_eq!(h.fake.input_opens(), 7, "nach dem Fenster wieder geöffnet");
        assert!(!h.shared.failed.load(Ordering::SeqCst), "wieder in Ordnung");
        h.drain_sent();
        h.speak(400, &mut voice());
        assert!(h.drain_sent().len() >= 18, "Frames fließen wieder");
    }

    #[test]
    fn failed_reopen_counts_against_limit() {
        let mut h = Harness::new();
        h.fake.set_fail_open(true);
        h.fake.fail_input();
        for _ in 0..20 {
            h.advance(Duration::from_millis(310));
        }
        assert!(h.shared.failed.load(Ordering::SeqCst));
        assert_eq!(h.fake.input_opens(), 1);
        // Taucht das Gerät wieder auf, erholt sich die Pipeline nach dem Fenster.
        h.fake.set_fail_open(false);
        h.advance(REOPEN_WINDOW);
        assert_eq!(h.fake.input_opens(), 2);
        assert!(!h.shared.failed.load(Ordering::SeqCst));
    }

    #[test]
    fn reopen_drops_stale_audio() {
        let mut h = Harness::new();
        let mut enc = Encoder::new().unwrap();
        h.fake.fail_output();
        h.advance(Duration::from_millis(10));
        // Während der Lücke kommt weiter Audio vom Server.
        for _ in 0..5 {
            h.incoming.try_send(enc.encode(&[0.2; FRAME])).unwrap();
        }
        h.advance(Duration::from_millis(10));
        assert!(h.engine.jitter.fill_ms() > 0);
        h.engine.cap_frame.extend_from_slice(&[0.5; 100]);
        h.advance(Duration::from_millis(300));
        assert_eq!(h.fake.output_opens(), 2);
        assert_eq!(h.engine.jitter.fill_ms(), 0, "veraltetes Audio verworfen");
        assert!(h.engine.cap_frame.is_empty());
    }

    #[test]
    fn stop_playback_flushes_device_ring() {
        let mut h = Harness::new();
        let mut enc = Encoder::new().unwrap();
        let mut n = 0u64;
        let frames_10ms = SPEAKER.rate as usize / 100;
        for _ in 0..30 {
            let mut frame = [0.0f32; FRAME];
            for s in frame.iter_mut() {
                n += 1;
                *s = 0.5 * (TAU * 440.0 * n as f32 / RATE as f32).sin();
            }
            h.incoming.try_send(enc.encode(&frame)).unwrap();
            h.advance(Duration::from_millis(10));
            h.fake.pull_output(frames_10ms);
            h.advance(Duration::from_millis(10));
            h.fake.pull_output(frames_10ms);
        }
        h.advance(Duration::from_millis(1));
        assert!(
            h.engine.playback.as_ref().unwrap().fill_ms() >= PLAYBACK_TARGET_MS,
            "Ringpuffer gefüllt"
        );
        h.shared.stop_playback.store(true, Ordering::SeqCst);
        h.advance(Duration::from_millis(1));
        let out = h.fake.pull_output(frames_10ms);
        assert!(
            out.iter().all(|s| *s == 0.0),
            "nach stop_playback noch {} im Gerätepuffer",
            rms(&out)
        );
    }

    #[test]
    fn reopen_limit_is_per_minute() {
        let mut h = Harness::new();
        for _ in 0..12 {
            h.fake.fail_input();
            h.advance(Duration::from_millis(10));
            h.advance(Duration::from_millis(300));
            h.advance(Duration::from_secs(15));
        }
        assert!(!h.shared.failed.load(Ordering::SeqCst));
        assert_eq!(h.fake.input_opens(), 13);
    }

    #[test]
    fn threaded_pipeline_sends_frames_and_stops() {
        let fake = FakeBackend::new(MIC, SPEAKER);
        let (tx, mut sent) = mpsc::channel(1000);
        let (_incoming, rx) = mpsc::channel::<Vec<u8>>(10);
        let mut p = CallPipeline::start(fake.clone(), tx, rx);
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fake.is_input_open() {
            assert!(Instant::now() < deadline, "Eingabe nie geöffnet");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut sig = voice();
        let buf: Vec<f32> = (0..MIC.rate as usize)
            .flat_map(|_| {
                let s = sig();
                [s, s]
            })
            .collect();
        for chunk in buf.chunks(882) {
            fake.feed_input(chunk);
        }
        let mut frames = 0;
        while frames < 45 {
            assert!(Instant::now() < deadline, "nur {frames} Frames");
            match sent.try_recv() {
                Ok(_) => frames += 1,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(!p.is_failed());
        p.set_muted(true);
        p.stop_playback();
        p.stop();
        assert!(!fake.is_input_open() && !fake.is_output_open());
    }
}
