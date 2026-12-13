//! Abtastratenwandlung mit Heruntermischen auf Mono (rubato, FFT).

use rubato::audioadapter_buffers::direct::SequentialSlice;
use rubato::{Fft, FixedSync, Resampler as _};

use crate::AudioError;

/// Blockgröße am Eingang: 5 ms, damit wenig im Puffer hängen bleibt.
const CHUNK_DIVISOR: u32 = 200;

/// Wandelt verschachtelte Samples mit `channels_in` Kanälen von `from` nach `to` Hz in Mono.
/// Nimmt Blöcke beliebiger Länge an und puffert Reste intern.
pub struct Resampler {
    channels: usize,
    /// `None`, wenn beide Raten gleich sind: dann wird nur heruntergemischt.
    fft: Option<Fft<f32>>,
    /// Mono-Samples mit Eingangsrate, die noch keinen ganzen Block ergeben.
    pending: Vec<f32>,
    /// Angefangener Mehrkanal-Frame vom Ende des letzten Aufrufs.
    partial: Vec<f32>,
    out_buf: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32, channels_in: usize) -> Result<Self, AudioError> {
        if from == 0 || to == 0 || channels_in == 0 {
            return Err(AudioError::Resample(format!(
                "ungültig: {from} Hz -> {to} Hz, {channels_in} Kanäle"
            )));
        }
        let fft = if from == to {
            None
        } else {
            let chunk = (from / CHUNK_DIVISOR).max(1) as usize;
            let fft = Fft::new(from as usize, to as usize, chunk, 1, FixedSync::Input)
                .map_err(|e| AudioError::Resample(e.to_string()))?;
            Some(fft)
        };
        let out_buf = vec![0.0; fft.as_ref().map_or(0, |f| f.output_frames_max())];
        Ok(Self {
            channels: channels_in,
            fft,
            pending: Vec::new(),
            partial: Vec::with_capacity(channels_in),
            out_buf,
        })
    }

    /// Gibt alle Mono-Samples zurück, die mit der bisherigen Eingabe fertig werden.
    ///
    /// Scheitert rubato, wird der interne Puffer verworfen (er soll nicht endlos
    /// wachsen) und der Fehler gemeldet; der nächste Aufruf beginnt frisch.
    pub fn process(&mut self, input: &[f32]) -> Result<Vec<f32>, AudioError> {
        self.downmix(input);
        let Some(fft) = self.fft.as_mut() else {
            return Ok(std::mem::take(&mut self.pending));
        };
        let mut out = Vec::new();
        let mut used = 0;
        while self.pending.len() - used >= fft.input_frames_next() {
            let need = fft.input_frames_next();
            let block = &self.pending[used..used + need];
            let out_len = self.out_buf.len();
            let step = SequentialSlice::new(block, 1, need)
                .and_then(|inp| {
                    SequentialSlice::new_mut(&mut self.out_buf, 1, out_len).map(|outp| (inp, outp))
                })
                .map_err(|e| e.to_string())
                .and_then(|(inp, mut outp)| {
                    fft.process_into_buffer(&inp, &mut outp, None)
                        .map_err(|e| e.to_string())
                });
            match step {
                Ok((n_in, n_out)) => {
                    used += n_in;
                    out.extend_from_slice(&self.out_buf[..n_out]);
                }
                Err(e) => {
                    self.pending.clear();
                    self.partial.clear();
                    return Err(AudioError::Resample(e));
                }
            }
        }
        self.pending.drain(..used);
        Ok(out)
    }

    /// Mischt verschachtelte Frames zu Mono und hängt sie an `pending`.
    fn downmix(&mut self, input: &[f32]) {
        let ch = self.channels;
        let mut rest = input;
        if !self.partial.is_empty() {
            let take = (ch - self.partial.len()).min(rest.len());
            self.partial.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if self.partial.len() < ch {
                return;
            }
            self.pending
                .push(self.partial.iter().sum::<f32>() / ch as f32);
            self.partial.clear();
        }
        let mut frames = rest.chunks_exact(ch);
        self.pending
            .extend(frames.by_ref().map(|f| f.iter().sum::<f32>() / ch as f32));
        self.partial.extend_from_slice(frames.remainder());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speist Stereo-Daten in unregelmäßigen Blöcken ein, wie sie ein Gerät liefert.
    fn feed(r: &mut Resampler, interleaved: &[f32], channels: usize) -> Vec<f32> {
        let sizes = [17usize, 441, 1000, 3, 512, 160];
        let mut out = Vec::new();
        let mut pos = 0;
        let mut i = 0;
        while pos < interleaved.len() {
            let n = (sizes[i % sizes.len()] * channels).min(interleaved.len() - pos);
            out.extend(r.process(&interleaved[pos..pos + n]).unwrap());
            pos += n;
            i += 1;
        }
        out
    }

    #[test]
    fn resample_44100_stereo_to_48000_mono_length() {
        let mut r = Resampler::new(44_100, 48_000, 2).unwrap();
        let stereo: Vec<f32> = (0..44_100)
            .flat_map(|n| {
                let s = 0.3 * (std::f32::consts::TAU * 440.0 * n as f32 / 44_100.0).sin();
                [s, s]
            })
            .collect();
        let out = feed(&mut r, &stereo, 2);
        let diff = (out.len() as f64 - 48_000.0).abs();
        assert!(diff <= 480.0, "Länge {}", out.len());
    }

    #[test]
    fn downmix_averages_channels() {
        let mut r = Resampler::new(48_000, 48_000, 2).unwrap();
        let out = r.process(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0]).unwrap();
        assert_eq!(out, vec![0.5, 0.5, 0.0]);
    }

    #[test]
    fn resample_keeps_tone_level() {
        let mut r = Resampler::new(16_000, 48_000, 1).unwrap();
        let mono: Vec<f32> = (0..16_000)
            .map(|n| 0.5 * (std::f32::consts::TAU * 300.0 * n as f32 / 16_000.0).sin())
            .collect();
        let out = feed(&mut r, &mono, 1);
        assert!(
            (out.len() as f64 - 48_000.0).abs() <= 480.0,
            "Länge {}",
            out.len()
        );
        let tail = &out[out.len() / 2..];
        let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt();
        assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.02, "RMS {rms}");
    }
}
