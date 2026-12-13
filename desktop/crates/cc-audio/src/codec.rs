//! Opus mit 48 kHz mono und 20-ms-Frames.

use crate::AudioError;

/// Abtastrate des Gesprächs.
pub const RATE: u32 = 48_000;
/// Samples pro Frame (20 ms bei 48 kHz).
pub const FRAME: usize = 960;

/// Höchstens so viele Bytes darf ein Paket haben (Empfehlung von libopus).
const MAX_PACKET: usize = 4000;
/// Größter Opus-Frame: 120 ms bei 48 kHz.
const MAX_FRAME: usize = 5760;

/// Opus-Encoder (VoIP, 24 kbit/s).
pub struct Encoder {
    inner: opus::Encoder,
}

impl Encoder {
    pub fn new() -> Result<Self, AudioError> {
        let mut inner = opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)
            .map_err(codec_err)?;
        inner
            .set_bitrate(opus::Bitrate::Bits(24_000))
            .map_err(codec_err)?;
        Ok(Self { inner })
    }

    /// Kodiert einen Frame. Bei einem Fehler von libopus kommt ein leeres Paket zurück.
    pub fn encode(&mut self, pcm: &[f32; FRAME]) -> Vec<u8> {
        self.inner
            .encode_vec_float(pcm, MAX_PACKET)
            .unwrap_or_default()
    }
}

/// Opus-Decoder mit Verschleierung verlorener Pakete (PLC).
pub struct Decoder {
    inner: opus::Decoder,
    buf: Vec<f32>,
}

impl Decoder {
    pub fn new() -> Result<Self, AudioError> {
        let inner = opus::Decoder::new(RATE, opus::Channels::Mono).map_err(codec_err)?;
        Ok(Self {
            inner,
            buf: vec![0.0; MAX_FRAME],
        })
    }

    /// Dekodiert ein Paket. Ist es kaputt, kommt stattdessen ein verschleierter Frame.
    pub fn decode(&mut self, pkt: &[u8]) -> Vec<f32> {
        if pkt.is_empty() {
            return self.conceal();
        }
        match self.inner.decode_float(pkt, &mut self.buf, false) {
            Ok(n) if n > 0 => self.buf[..n].to_vec(),
            _ => self.conceal(),
        }
    }

    /// Opus-PLC: ein geschätzter Frame mit `FRAME` Samples.
    pub fn conceal(&mut self) -> Vec<f32> {
        // Ein leeres Paket heißt für libopus „verloren“; die Puffergröße legt die Länge fest.
        let out = &mut self.buf[..FRAME];
        match self.inner.decode_float(&[], out, false) {
            Ok(n) if n == FRAME => out.to_vec(),
            _ => vec![0.0; FRAME],
        }
    }
}

fn codec_err(e: opus::Error) -> AudioError {
    AudioError::Codec(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(freq: f32, amp: f32, samples: usize) -> Vec<f32> {
        (0..samples)
            .map(|n| amp * (TAU * freq * n as f32 / RATE as f32).sin())
            .collect()
    }

    fn energy(x: &[f32]) -> f64 {
        x.iter().map(|&s| (s as f64) * (s as f64)).sum()
    }

    /// Frequenz mit der größten DFT-Amplitude zwischen 100 und 4000 Hz, in 5-Hz-Schritten.
    fn dominant_freq(x: &[f32]) -> f32 {
        let mut best = (0.0f32, 0.0f64);
        let mut f = 100.0f32;
        while f <= 4000.0 {
            let w = std::f64::consts::TAU * f as f64 / RATE as f64;
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (n, &s) in x.iter().enumerate() {
                let p = w * n as f64;
                re += s as f64 * p.cos();
                im -= s as f64 * p.sin();
            }
            let mag = re * re + im * im;
            if mag > best.1 {
                best = (f, mag);
            }
            f += 5.0;
        }
        best.0
    }

    #[test]
    fn opus_roundtrip_keeps_tone() {
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new().unwrap();
        let input = tone(440.0, 0.5, FRAME * 50);
        let mut output = Vec::new();
        for frame in input.as_chunks::<FRAME>().0 {
            let pkt = enc.encode(frame);
            assert!(!pkt.is_empty());
            let pcm = dec.decode(&pkt);
            assert_eq!(pcm.len(), FRAME);
            output.extend(pcm);
        }
        // Einschwingen und Codec-Verzögerung überspringen: ab 200 ms vergleichen.
        let skip = FRAME * 10;
        let ratio = energy(&output[skip..]) / energy(&input[skip..]);
        assert!(ratio > 0.5, "Energieanteil {ratio}");
        let f = dominant_freq(&output[skip..skip + FRAME * 10]);
        assert!((f - 440.0).abs() <= 20.0, "dominante Frequenz {f}");
    }

    #[test]
    fn conceal_returns_full_frame() {
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new().unwrap();
        // Auch ohne vorheriges Paket kommt ein ganzer Frame.
        assert_eq!(dec.conceal().len(), FRAME);
        let input = tone(440.0, 0.5, FRAME);
        let pkt = enc.encode(input.as_slice().try_into().unwrap());
        assert_eq!(dec.decode(&pkt).len(), FRAME);
        let plc = dec.conceal();
        assert_eq!(plc.len(), FRAME);
        assert!(plc.iter().all(|s| s.is_finite()));
    }

    #[test]
    fn decode_garbage_yields_full_frame() {
        let mut dec = Decoder::new().unwrap();
        assert_eq!(dec.decode(&[0xff; 3]).len(), FRAME);
    }
}
