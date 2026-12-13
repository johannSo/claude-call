//! Audio des Desktop-Clients: Opus, Resampling und Jitter-Buffer.

pub mod codec;
pub mod jitter;
pub mod resample;

pub use codec::{Decoder, Encoder, FRAME, RATE};
pub use jitter::{JitterBuffer, Popped};
pub use resample::Resampler;

use std::fmt;

/// Fehler der Audio-Bausteine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// Opus ließ sich nicht anlegen oder einstellen.
    Codec(String),
    /// Der Resampler ließ sich nicht anlegen.
    Resample(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Codec(m) => write!(f, "Opus: {m}"),
            AudioError::Resample(m) => write!(f, "Resampling: {m}"),
        }
    }
}

impl std::error::Error for AudioError {}
