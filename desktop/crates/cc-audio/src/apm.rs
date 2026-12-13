//! Echo-Unterdrückung, Rauschunterdrückung, Lautstärkeregelung und Hochpass mit WebRTC-APM.

use std::ffi::c_int;
use std::ptr::NonNull;

use crate::AudioError;

/// Samples pro 10-ms-Block bei 48 kHz.
pub const BLOCK: usize = 480;

/// Abtastrate, für die die 10-ms-Blöcke mit `BLOCK` Samples gelten.
const RATE: u32 = 48_000;
/// Rauschunterdrückung „mittel“ (`kModerate`).
const NS_MODERATE: c_int = 1;

#[repr(C)]
struct CcApm {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn cc_apm_create(rate: c_int) -> *mut CcApm;
    fn cc_apm_destroy(h: *mut CcApm);
    fn cc_apm_apply_config(
        h: *mut CcApm,
        echo: bool,
        noise: bool,
        ns_level: c_int,
        gain: bool,
        high_pass: bool,
    ) -> c_int;
    fn cc_apm_process_stream(h: *mut CcApm, data: *mut f32, frames: usize) -> c_int;
    fn cc_apm_process_reverse_stream(h: *mut CcApm, data: *mut f32, frames: usize) -> c_int;
    fn cc_apm_set_stream_delay_ms(h: *mut CcApm, ms: c_int) -> c_int;
}

/// WebRTC Audio Processing für ein Gespräch, mono: Echo-Unterdrückung (AEC3),
/// Rauschunterdrückung (mittel), automatische Lautstärkeregelung (AGC2, adaptiv digital)
/// und Hochpass.
pub struct Apm {
    handle: NonNull<CcApm>,
    delay_ms: c_int,
}

// Die APM-Instanz gehört allein diesem Wert; Aufrufe brauchen `&mut self`.
unsafe impl Send for Apm {}

impl Apm {
    /// Legt die Verarbeitung für `rate` Hz an. Unterstützt wird nur 48 000.
    pub fn new(rate: u32) -> Result<Apm, AudioError> {
        if rate != RATE {
            return Err(AudioError::Apm(format!(
                "nur {RATE} Hz unterstützt, nicht {rate} Hz"
            )));
        }
        // SAFETY: Der Shim fängt C++-Ausnahmen ab und liefert dann null.
        let raw = unsafe { cc_apm_create(rate as c_int) };
        let handle =
            NonNull::new(raw).ok_or_else(|| AudioError::Apm("Anlegen fehlgeschlagen".into()))?;
        let apm = Apm {
            handle,
            delay_ms: 0,
        };
        // SAFETY: `handle` ist gültig, bis `drop` ihn freigibt.
        let rc = unsafe {
            cc_apm_apply_config(apm.handle.as_ptr(), true, true, NS_MODERATE, true, true)
        };
        if rc != 0 {
            return Err(AudioError::Apm(format!("Konfiguration abgelehnt ({rc})")));
        }
        Ok(apm)
    }

    /// Claudes Stimme, bevor sie zum Lautsprecher geht (Referenz für die Echo-Unterdrückung).
    /// Ein Fehler der APM kommt als `AudioError::Apm` zurück; der Block darf trotzdem
    /// abgespielt werden.
    pub fn process_render(&mut self, frame10ms: &mut [f32; BLOCK]) -> Result<(), AudioError> {
        // SAFETY: gültiger Handle, Puffer mit genau `BLOCK` Samples.
        let rc = unsafe {
            cc_apm_process_reverse_stream(self.handle.as_ptr(), frame10ms.as_mut_ptr(), BLOCK)
        };
        check("ProcessReverseStream", rc)
    }

    /// Mikrofon, wird an Ort und Stelle bereinigt. Bei einem Fehler der APM ist der
    /// Block womöglich unbearbeitet; der Fehler kommt als `AudioError::Apm` zurück.
    pub fn process_capture(&mut self, frame10ms: &mut [f32; BLOCK]) -> Result<(), AudioError> {
        // SAFETY: gültiger Handle, Puffer mit genau `BLOCK` Samples. Die APM
        // verlangt den Verzögerungshinweis vor jedem `ProcessStream`.
        let (delay_rc, rc) = unsafe {
            let delay_rc = cc_apm_set_stream_delay_ms(self.handle.as_ptr(), self.delay_ms);
            let rc = cc_apm_process_stream(self.handle.as_ptr(), frame10ms.as_mut_ptr(), BLOCK);
            (delay_rc, rc)
        };
        check("ProcessStream", rc)?;
        check("set_stream_delay_ms", delay_rc)
    }

    /// Hinweis auf die Latenz zwischen Ausgabe und Aufnahme.
    pub fn set_delay_ms(&mut self, ms: i32) {
        self.delay_ms = ms.clamp(0, 500);
    }
}

/// `kBadStreamParameterWarning`: nur eine Warnung, die APM hat trotzdem gearbeitet.
const BAD_STREAM_PARAMETER_WARNING: c_int = -13;

/// Wandelt einen Rückgabewert der APM (0 = gut) in ein `Result`.
fn check(what: &str, rc: c_int) -> Result<(), AudioError> {
    match rc {
        0 | BAD_STREAM_PARAMETER_WARNING => Ok(()),
        rc => Err(AudioError::Apm(format!("{what}: Fehler {rc}"))),
    }
}

impl Drop for Apm {
    fn drop(&mut self) {
        // SAFETY: `handle` stammt aus `cc_apm_create` und wird nur hier freigegeben.
        unsafe { cc_apm_destroy(self.handle.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: usize = 48_000;
    const SECONDS: usize = 3;
    /// Einschwingzeit: gemessen wird ab Sekunde 1,5.
    const SETTLE: usize = RATE * 3 / 2;
    const ECHO_DELAY: usize = RATE * 40 / 1000;

    /// Feste Pseudo-Zufallsfolge (xorshift32), gleichverteilt in -1..1.
    struct Rng(u32);

    impl Rng {
        fn next(&mut self) -> f32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            (x as f32 / u32::MAX as f32) * 2.0 - 1.0
        }
    }

    /// Sprachähnliches Rauschen: tiefpassgefiltert und mit Silbenrhythmus (4 Hz) moduliert.
    fn far_end(rng: &mut Rng, len: usize) -> Vec<f32> {
        let mut lp = 0.0f32;
        (0..len)
            .map(|n| {
                lp += 0.3 * (rng.next() - lp);
                let t = n as f32 / RATE as f32;
                let env = 0.6 + 0.4 * (std::f32::consts::TAU * 4.0 * t).sin();
                0.5 * lp * env
            })
            .collect()
    }

    fn energy(x: &[f32]) -> f64 {
        x.iter().map(|&s| s as f64 * s as f64).sum()
    }

    /// Leistung bei `freq` (DFT-Betragsquadrat, normiert auf die Länge).
    fn tone_power(x: &[f32], freq: f64) -> f64 {
        let w = std::f64::consts::TAU * freq / RATE as f64;
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (n, &s) in x.iter().enumerate() {
            re += s as f64 * (w * n as f64).cos();
            im -= s as f64 * (w * n as f64).sin();
        }
        (re * re + im * im) / x.len() as f64
    }

    /// Lässt Render und Capture blockweise durch die APM laufen.
    /// `capture` enthält das Echo schon; zurück kommt die bereinigte Aufnahme.
    fn run(render: &[f32], capture: &[f32]) -> Vec<f32> {
        let mut apm = Apm::new(48_000).unwrap();
        apm.set_delay_ms(40);
        let mut out = Vec::with_capacity(capture.len());
        for (r, c) in render
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .zip(capture.as_chunks::<BLOCK>().0)
        {
            let mut r = *r;
            apm.process_render(&mut r).unwrap();
            let mut c = *c;
            apm.process_capture(&mut c).unwrap();
            out.extend_from_slice(&c);
        }
        out
    }

    fn echo_of(render: &[f32], rng: &mut Rng) -> Vec<f32> {
        (0..render.len())
            .map(|n| {
                let echo = if n >= ECHO_DELAY {
                    0.5 * render[n - ECHO_DELAY]
                } else {
                    0.0
                };
                echo + 0.001 * rng.next()
            })
            .collect()
    }

    fn db(ratio: f64) -> f64 {
        10.0 * ratio.log10()
    }

    #[test]
    fn aec_reduces_synthetic_echo() {
        let mut rng = Rng(0x1234_5678);
        let render = far_end(&mut rng, RATE * SECONDS);
        let capture = echo_of(&render, &mut rng);
        let cleaned = run(&render, &capture);
        let reduction = db(energy(&capture[SETTLE..]) / energy(&cleaned[SETTLE..]));
        eprintln!("Echo-Dämpfung ab 1,5 s: {reduction:.1} dB");
        assert!(reduction >= 10.0, "nur {reduction:.1} dB");
    }

    #[test]
    fn near_end_speech_survives() {
        let mut rng = Rng(0x9e37_79b9);
        let render = far_end(&mut rng, RATE * SECONDS);
        let tone: Vec<f32> = (0..render.len())
            .map(|n| 0.1 * (std::f32::consts::TAU * 300.0 * n as f32 / RATE as f32).sin())
            .collect();
        let capture: Vec<f32> = echo_of(&render, &mut rng)
            .iter()
            .zip(&tone)
            .map(|(e, t)| e + t)
            .collect();
        let cleaned = run(&render, &capture);
        let kept = db(tone_power(&cleaned[SETTLE..], 300.0) / tone_power(&tone[SETTLE..], 300.0));
        eprintln!("300-Hz-Ton nach APM: {kept:.1} dB");
        assert!(kept >= -6.0, "Ton um {kept:.1} dB gedämpft");
    }

    #[test]
    fn apm_error_codes_map_to_result() {
        assert!(check("x", 0).is_ok());
        assert!(check("x", BAD_STREAM_PARAMETER_WARNING).is_ok());
        assert_eq!(
            check("ProcessStream", -8),
            Err(AudioError::Apm("ProcessStream: Fehler -8".into()))
        );
    }

    #[test]
    fn rejects_unsupported_rate() {
        assert!(Apm::new(44_100).is_err());
    }
}
