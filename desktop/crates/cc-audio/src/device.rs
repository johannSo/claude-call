//! Audiogeräte: die Schnittstelle zum Gerät, das Standardgerät über `cpal` und ein Fake
//! für Tests.
//!
//! Die Callbacks laufen im Echtzeit-Thread des Geräts. Sie dürfen weder blockieren noch
//! nennenswert Speicher anlegen; die Pipeline legt deshalb Ringpuffer dazwischen.

use std::sync::{Arc, Mutex, MutexGuard};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat, StreamConfig, SupportedStreamConfig};

use crate::AudioError;

/// Bekommt die aufgenommenen Samples, verschachtelt mit der Kanalzahl des Geräts.
pub type InputCallback = Box<dyn FnMut(&[f32]) + Send>;
/// Füllt den Ausgabepuffer, verschachtelt mit der Kanalzahl des Geräts.
pub type OutputCallback = Box<dyn FnMut(&mut [f32]) + Send>;
/// Wird gerufen, wenn der Stream unbrauchbar geworden ist (etwa weil das Gerät fehlt).
pub type ErrorCallback = Box<dyn Fn() + Send>;

/// Format eines geöffneten Streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    pub rate: u32,
    pub channels: u16,
}

/// Ein Audiosystem mit je einem Eingabe- und Ausgabestream.
///
/// Ein neues `open_*` ersetzt den bisherigen Stream derselben Richtung.
pub trait AudioBackend: Send {
    fn open_input(
        &mut self,
        cb: InputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError>;

    fn open_output(
        &mut self,
        fill: OutputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError>;

    /// Schließt beide Streams. Danach ruft das Backend keinen Callback mehr.
    fn close(&mut self);
}

impl<B: AudioBackend + ?Sized> AudioBackend for Box<B> {
    fn open_input(
        &mut self,
        cb: InputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        (**self).open_input(cb, on_err)
    }

    fn open_output(
        &mut self,
        fill: OutputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        (**self).open_output(fill, on_err)
    }

    fn close(&mut self) {
        (**self).close()
    }
}

// ---------------------------------------------------------------------------
// cpal
// ---------------------------------------------------------------------------

/// Das jeweils aktuelle Standardgerät des Systems (unter Linux ALSA `default`, also bei
/// PipeWire über `pipewire-alsa` das eingestellte Standardgerät).
///
/// Jedes `open_*` fragt das Standardgerät neu ab. Nach einem Fehler öffnet ein neuer
/// Aufruf deshalb das Gerät, das dann Standard ist.
#[derive(Default)]
pub struct CpalBackend {
    input: Option<cpal::Stream>,
    output: Option<cpal::Stream>,
}

impl CpalBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioBackend for CpalBackend {
    fn open_input(
        &mut self,
        mut cb: InputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        self.input = None;
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or_else(|| AudioError::Device("kein Eingabegerät".into()))?;
        let default = device.default_input_config().map_err(device_err)?;
        let ranges: Vec<_> = device
            .supported_input_configs()
            .map(Iterator::collect)
            .unwrap_or_default();
        let format = choose_format(&default, &ranges)?;
        let config = default.config();
        let err = error_handler("Aufnahme", on_err);
        let stream = match format {
            SampleFormat::F32 => device.build_input_stream(
                config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| cb(data),
                err,
                None,
            ),
            _ => {
                let mut scratch = Vec::<f32>::new();
                device.build_input_stream(
                    config,
                    move |data: &[i16], _: &cpal::InputCallbackInfo| {
                        scratch.clear();
                        scratch.extend(data.iter().map(|&s| f32::from(s) / 32_768.0));
                        cb(&scratch);
                    },
                    err,
                    None,
                )
            }
        }
        .map_err(device_err)?;
        stream.play().map_err(device_err)?;
        self.input = Some(stream);
        Ok(info(&config))
    }

    fn open_output(
        &mut self,
        mut fill: OutputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        self.output = None;
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Device("kein Ausgabegerät".into()))?;
        let default = device.default_output_config().map_err(device_err)?;
        let ranges: Vec<_> = device
            .supported_output_configs()
            .map(Iterator::collect)
            .unwrap_or_default();
        let format = choose_format(&default, &ranges)?;
        let config = default.config();
        let err = error_handler("Wiedergabe", on_err);
        let stream = match format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| fill(data),
                err,
                None,
            ),
            _ => {
                let mut scratch = Vec::<f32>::new();
                device.build_output_stream(
                    config,
                    move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        scratch.clear();
                        scratch.resize(data.len(), 0.0);
                        fill(&mut scratch);
                        for (d, s) in data.iter_mut().zip(&scratch) {
                            *d = (s.clamp(-1.0, 1.0) * 32_767.0) as i16;
                        }
                    },
                    err,
                    None,
                )
            }
        }
        .map_err(device_err)?;
        stream.play().map_err(device_err)?;
        self.output = Some(stream);
        Ok(info(&config))
    }

    fn close(&mut self) {
        self.input = None;
        self.output = None;
    }
}

/// `f32` bevorzugt, sonst `i16`; andere Formate unterstützt der Client nicht.
fn choose_format(
    default: &SupportedStreamConfig,
    ranges: &[cpal::SupportedStreamConfigRange],
) -> Result<SampleFormat, AudioError> {
    let supports = |fmt: SampleFormat| {
        default.sample_format() == fmt
            || ranges.iter().any(|r| {
                r.sample_format() == fmt
                    && r.channels() == default.channels()
                    && (r.min_sample_rate()..=r.max_sample_rate()).contains(&default.sample_rate())
            })
    };
    [SampleFormat::F32, SampleFormat::I16]
        .into_iter()
        .find(|&f| supports(f))
        .ok_or_else(|| {
            AudioError::Device(format!(
                "Sample-Format {} wird nicht unterstützt",
                default.sample_format()
            ))
        })
}

/// Fehler, nach denen der Stream weiterläuft, werden nur protokolliert. Alle anderen
/// melden `on_err`.
fn error_handler(what: &'static str, on_err: ErrorCallback) -> impl FnMut(cpal::Error) + Send {
    move |e: cpal::Error| match e.kind() {
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
            tracing::debug!("{what}: {e}");
        }
        _ => {
            tracing::warn!("{what}: Stream-Fehler: {e}");
            on_err();
        }
    }
}

fn info(config: &StreamConfig) -> StreamInfo {
    StreamInfo {
        rate: config.sample_rate,
        channels: config.channels,
    }
}

fn device_err(e: cpal::Error) -> AudioError {
    AudioError::Device(e.to_string())
}

// ---------------------------------------------------------------------------
// Fake
// ---------------------------------------------------------------------------

/// Backend für Tests, ohne Gerät und ohne Echtzeit-Thread.
///
/// Der Test liefert die Eingabe mit [`feed_input`](Self::feed_input), holt die Ausgabe
/// mit [`pull_output`](Self::pull_output) (sie wird auch aufgezeichnet) und löst Fehler
/// mit [`fail_input`](Self::fail_input) oder [`fail_output`](Self::fail_output) aus.
/// Klone teilen sich denselben Zustand: Der Test behält einen Klon und gibt den anderen
/// an Pipeline oder Klingelton.
#[derive(Clone)]
pub struct FakeBackend {
    inner: Arc<Mutex<FakeInner>>,
}

/// Teilbar, damit der Fehler-Callback außerhalb der Sperre des Fakes laufen kann.
type SharedErrorCallback = Arc<Mutex<ErrorCallback>>;

fn call_err(cb: Option<SharedErrorCallback>) {
    if let Some(cb) = cb {
        (cb.lock().unwrap_or_else(|e| e.into_inner()))();
    }
}

struct FakeInner {
    input_info: StreamInfo,
    output_info: StreamInfo,
    input: Option<(InputCallback, SharedErrorCallback)>,
    output: Option<(OutputCallback, SharedErrorCallback)>,
    input_opens: usize,
    output_opens: usize,
    fail_open: bool,
    recorded: Vec<f32>,
}

impl FakeBackend {
    pub fn new(input: StreamInfo, output: StreamInfo) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeInner {
                input_info: input,
                output_info: output,
                input: None,
                output: None,
                input_opens: 0,
                output_opens: 0,
                fail_open: false,
                recorded: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FakeInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Gibt verschachtelte Samples an den offenen Eingabestream. `false`, wenn keiner offen ist.
    pub fn feed_input(&self, samples: &[f32]) -> bool {
        match self.lock().input.as_mut() {
            Some((cb, _)) => {
                cb(samples);
                true
            }
            None => false,
        }
    }

    /// Holt `frames` Frames (verschachtelt) aus dem Ausgabestream und zeichnet sie auf.
    /// Ohne offenen Stream kommt Stille, die nicht aufgezeichnet wird.
    pub fn pull_output(&self, frames: usize) -> Vec<f32> {
        let mut inner = self.lock();
        let mut buf = vec![0.0; frames * usize::from(inner.output_info.channels)];
        if let Some((fill, _)) = inner.output.as_mut() {
            fill(&mut buf);
            inner.recorded.extend_from_slice(&buf);
        }
        buf
    }

    /// Alles bisher Ausgegebene.
    pub fn recorded(&self) -> Vec<f32> {
        self.lock().recorded.clone()
    }

    /// Meldet einen Fehler des Eingabestreams (wie ein abgezogenes Gerät).
    pub fn fail_input(&self) {
        // Den Callback außerhalb der Sperre rufen, damit er das Backend benutzen darf.
        let cb = self.lock().input.as_ref().map(|(_, e)| Arc::clone(e));
        call_err(cb);
    }

    /// Meldet einen Fehler des Ausgabestreams.
    pub fn fail_output(&self) {
        let cb = self.lock().output.as_ref().map(|(_, e)| Arc::clone(e));
        call_err(cb);
    }

    /// Lässt alle folgenden `open_*` scheitern (oder wieder gelingen).
    pub fn set_fail_open(&self, fail: bool) {
        self.lock().fail_open = fail;
    }

    /// Wie oft ein Eingabestream erfolgreich geöffnet wurde.
    pub fn input_opens(&self) -> usize {
        self.lock().input_opens
    }

    /// Wie oft ein Ausgabestream erfolgreich geöffnet wurde.
    pub fn output_opens(&self) -> usize {
        self.lock().output_opens
    }

    pub fn is_input_open(&self) -> bool {
        self.lock().input.is_some()
    }

    pub fn is_output_open(&self) -> bool {
        self.lock().output.is_some()
    }
}

impl AudioBackend for FakeBackend {
    fn open_input(
        &mut self,
        cb: InputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        let mut inner = self.lock();
        inner.input = None;
        if inner.fail_open {
            return Err(AudioError::Device("Fake: Öffnen schlägt fehl".into()));
        }
        inner.input = Some((cb, Arc::new(Mutex::new(on_err))));
        inner.input_opens += 1;
        Ok(inner.input_info)
    }

    fn open_output(
        &mut self,
        fill: OutputCallback,
        on_err: ErrorCallback,
    ) -> Result<StreamInfo, AudioError> {
        let mut inner = self.lock();
        inner.output = None;
        if inner.fail_open {
            return Err(AudioError::Device("Fake: Öffnen schlägt fehl".into()));
        }
        inner.output = Some((fill, Arc::new(Mutex::new(on_err))));
        inner.output_opens += 1;
        Ok(inner.output_info)
    }

    fn close(&mut self) {
        let mut inner = self.lock();
        inner.input = None;
        inner.output = None;
    }
}
