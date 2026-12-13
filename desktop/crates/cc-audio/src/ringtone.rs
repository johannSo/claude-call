//! Synthetischer Klingelton: 480 Hz und 620 Hz zusammen, 1 s an, 2 s aus, in Schleife.

use std::f32::consts::TAU;
use std::sync::{Arc, OnceLock};

use crate::AudioError;
use crate::device::{AudioBackend, StreamInfo};

/// Frequenzen der beiden Töne in Hz.
const TONES: [f32; 2] = [480.0, 620.0];
/// Dauer des Tons und der ganzen Periode in Sekunden.
const ON_SECS: u64 = 1;
const PERIOD_SECS: u64 = 3;
/// Ein- und Ausblenden gegen Knacken, in Sekunden.
const RAMP_SECS: f32 = 0.01;

/// Spielt den Klingelton über das Ausgabegerät des Backends, bis
/// [`stop`](Self::stop) gerufen oder der Wert verworfen wird.
///
/// Meldet der laufende Stream einen Fehler, wird das nur protokolliert: Das Klingeln ist
/// kurz, und das Overlay zeigt den Anruf ohnehin.
pub struct Ringtone {
    backend: Box<dyn AudioBackend>,
}

impl Ringtone {
    /// `volume` von 0 bis 1 ist die Spitzenamplitude. Lässt sich das Ausgabegerät nicht
    /// öffnen, kommt der Fehler zurück.
    pub fn start<B: AudioBackend + 'static>(
        backend: B,
        volume: f32,
    ) -> Result<Ringtone, AudioError> {
        let mut backend: Box<dyn AudioBackend> = Box::new(backend);
        // Rate und Kanäle kennt erst das geöffnete Gerät; bis dahin kommt Stille.
        let info = Arc::new(OnceLock::<StreamInfo>::new());
        let mut synth = Synth::new(volume);
        let cb_info = Arc::clone(&info);
        let fill = Box::new(move |out: &mut [f32]| match cb_info.get() {
            Some(i) => synth.fill(out, *i),
            None => out.fill(0.0),
        });
        let on_err = Box::new(|| tracing::warn!("Klingelton: Stream-Fehler"));
        let i = backend.open_output(fill, on_err)?;
        if i.rate == 0 || i.channels == 0 {
            backend.close();
            return Err(AudioError::Device(format!(
                "unbrauchbares Ausgabeformat {i:?}"
            )));
        }
        let _ = info.set(i);
        Ok(Ringtone { backend })
    }

    /// Hört auf zu klingeln. Mehrfacher Aufruf schadet nicht.
    pub fn stop(&mut self) {
        self.backend.close();
    }
}

impl Drop for Ringtone {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Erzeugt den Ton Frame für Frame.
struct Synth {
    volume: f32,
    /// Frames seit dem Start.
    pos: u64,
}

impl Synth {
    fn new(volume: f32) -> Self {
        Self {
            volume: volume.clamp(0.0, 1.0),
            pos: 0,
        }
    }

    fn fill(&mut self, out: &mut [f32], info: StreamInfo) {
        let rate = u64::from(info.rate);
        let ch = usize::from(info.channels);
        for frame in out.chunks_mut(ch) {
            let s = self.sample(rate);
            frame.fill(s);
            self.pos += 1;
        }
    }

    fn sample(&self, rate: u64) -> f32 {
        let in_period = self.pos % (PERIOD_SECS * rate);
        if in_period >= ON_SECS * rate {
            return 0.0;
        }
        // Ganzzahlige Frequenzen: Nach jeder Sekunde beginnt die Phase wieder bei 0, so
        // bleibt `t` klein und genau.
        let t = (in_period % rate) as f32 / rate as f32;
        let on = in_period as f32 / rate as f32;
        let ramp = (on / RAMP_SECS)
            .min((ON_SECS as f32 - on) / RAMP_SECS)
            .clamp(0.0, 1.0);
        let tone: f32 = TONES.iter().map(|f| (TAU * f * t).sin()).sum();
        self.volume * ramp * tone / TONES.len() as f32
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;
    use crate::device::{FakeBackend, StreamInfo};

    const INFO: StreamInfo = StreamInfo {
        rate: 44_100,
        channels: 2,
    };

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    /// Betrag der Frequenz `f` im Signal (Goertzel, normiert auf die Amplitude).
    fn tone(x: &[f32], f: f32, rate: u32) -> f32 {
        let w = TAU * f / rate as f32;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (n, s) in x.iter().enumerate() {
            re += s * (w * n as f32).cos();
            im += s * (w * n as f32).sin();
        }
        2.0 * (re * re + im * im).sqrt() / x.len() as f32
    }

    fn left(x: &[f32]) -> Vec<f32> {
        x.chunks(2).map(|f| f[0]).collect()
    }

    #[test]
    fn ringtone_has_energy_then_pause() {
        let fake = FakeBackend::new(INFO, INFO);
        let mut ring = Ringtone::start(fake.clone(), 0.8).unwrap();
        let rate = INFO.rate as usize;
        // Die Ausgabe in kleinen Blöcken holen, wie ein Gerät es tut.
        let pull = |secs: f32| -> Vec<f32> {
            let mut out = Vec::new();
            for _ in 0..(secs * 100.0) as usize {
                out.extend(fake.pull_output(rate / 100));
            }
            out
        };
        for cycle in 0..2 {
            let on = left(&pull(1.0));
            let core = &on[rate / 20..rate - rate / 20];
            assert!(rms(core) > 0.2, "Zyklus {cycle}: zu leise ({})", rms(core));
            assert!(
                on.iter().all(|s| s.abs() <= 0.8 + 1e-3),
                "lauter als volume"
            );
            assert!(tone(core, 480.0, INFO.rate) > 0.2, "480 Hz fehlt");
            assert!(tone(core, 620.0, INFO.rate) > 0.2, "620 Hz fehlt");
            assert!(tone(core, 1_000.0, INFO.rate) < 0.02);
            let off = pull(2.0);
            assert!(
                off.iter().all(|s| *s == 0.0),
                "Zyklus {cycle}: Pause nicht still"
            );
        }
        ring.stop();
        assert!(!fake.is_output_open());
    }

    #[test]
    fn ringtone_volume_scales() {
        let fake = FakeBackend::new(INFO, INFO);
        let _ring = Ringtone::start(fake.clone(), 0.1).unwrap();
        let on = fake.pull_output(INFO.rate as usize / 2);
        let peak = on.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05 && peak <= 0.1 + 1e-3, "Spitze {peak}");
    }

    #[test]
    fn ringtone_open_failure_is_error() {
        let fake = FakeBackend::new(INFO, INFO);
        fake.set_fail_open(true);
        assert!(Ringtone::start(fake.clone(), 0.5).is_err());
    }

    #[test]
    fn drop_stops_ringtone() {
        let fake = FakeBackend::new(INFO, INFO);
        drop(Ringtone::start(fake.clone(), 0.5).unwrap());
        assert!(!fake.is_output_open());
    }
}
