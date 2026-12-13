use std::time::Duration;

const START_SECS: f64 = 1.0;
const MAX_SECS: f64 = 60.0;
const JITTER: f64 = 0.2;

/// Wartezeit zwischen Verbindungsversuchen: 1 s, verdoppelt bis 60 s, ±20 % gestreut.
#[derive(Debug, Clone)]
pub struct Backoff {
    base: f64,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Backoff {
    pub fn new() -> Self {
        Self { base: START_SECS }
    }

    /// `rng` liegt in 0..=1; 0.5 ergibt genau die Basiszeit.
    pub fn next(&mut self, rng: f64) -> Duration {
        let rng = rng.clamp(0.0, 1.0);
        let factor = 1.0 + (rng * 2.0 - 1.0) * JITTER;
        let wait = self.base * factor;
        self.base = (self.base * 2.0).min(MAX_SECS);
        Duration::from_secs_f64(wait)
    }

    pub fn reset(&mut self) {
        self.base = START_SECS;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_and_caps_at_60() {
        let mut b = Backoff::new();
        let got: Vec<f64> = (0..9).map(|_| b.next(0.5).as_secs_f64()).collect();
        assert_eq!(got, vec![1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0, 60.0]);
    }

    #[test]
    fn jitter_stays_within_20_percent() {
        let mut lo = Backoff::new();
        let mut hi = Backoff::new();
        let a = lo.next(0.0).as_secs_f64();
        let z = hi.next(1.0).as_secs_f64();
        assert!((a - 0.8).abs() < 1e-9, "{a}");
        assert!((z - 1.2).abs() < 1e-9, "{z}");
        // Auch am Deckel bleibt die Streuung bei ±20 %.
        for _ in 0..10 {
            lo.next(0.5);
        }
        assert!((lo.next(1.0).as_secs_f64() - 72.0).abs() < 1e-9);
    }

    #[test]
    fn reset_starts_over() {
        let mut b = Backoff::new();
        b.next(0.5);
        b.next(0.5);
        b.reset();
        assert_eq!(b.next(0.5), Duration::from_secs(1));
    }
}
