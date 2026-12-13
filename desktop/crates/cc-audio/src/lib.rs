//! Audio des Desktop-Clients: Opus, Resampling, Jitter-Buffer und Echo-Unterdrückung.

pub mod apm;
pub mod codec;
pub mod device;
pub mod jitter;
pub mod pipeline;
pub mod resample;
pub mod ringtone;

pub use apm::Apm;
pub use codec::{Decoder, Encoder, FRAME, RATE};
pub use device::{AudioBackend, CpalBackend, FakeBackend, StreamInfo};
pub use jitter::{JitterBuffer, Popped};
pub use pipeline::CallPipeline;
pub use resample::Resampler;
pub use ringtone::Ringtone;

use std::fmt;

/// Fehler der Audio-Bausteine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// Opus ließ sich nicht anlegen oder einstellen.
    Codec(String),
    /// Der Resampler ließ sich nicht anlegen.
    Resample(String),
    /// WebRTC-APM ließ sich nicht anlegen oder einstellen.
    Apm(String),
    /// Ein Audiogerät ließ sich nicht öffnen.
    Device(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Codec(m) => write!(f, "Opus: {m}"),
            AudioError::Resample(m) => write!(f, "Resampling: {m}"),
            AudioError::Apm(m) => write!(f, "Audioverarbeitung: {m}"),
            AudioError::Device(m) => write!(f, "Audiogerät: {m}"),
        }
    }
}

impl std::error::Error for AudioError {}
