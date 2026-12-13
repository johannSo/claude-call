//! Jitter-Buffer für empfangene Opus-Pakete (je 20 ms).

use std::collections::VecDeque;

/// Ergebnis von [`JitterBuffer::pop`] für den nächsten 20-ms-Takt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Popped {
    /// Dieses Paket dekodieren.
    Packet(Vec<u8>),
    /// Paket fehlt: Opus-PLC einsetzen.
    Conceal,
    /// Nichts abspielen.
    Silence,
}

/// Dauer eines Pakets.
const PACKET_MS: u32 = 20;
/// So oft wird bei leerem Puffer verschleiert, bevor Stille kommt.
const MAX_CONCEAL: u32 = 3;

/// Puffert Pakete, füllt vor dem Abspielen bis `target_ms` und begrenzt auf `max_ms`.
pub struct JitterBuffer {
    queue: VecDeque<Vec<u8>>,
    target_packets: usize,
    max_packets: usize,
    /// Wird gerade abgespielt (sonst wird vorgepuffert)?
    playing: bool,
    /// Fehlende Pakete in Folge seit dem letzten abgespielten.
    misses: u32,
    /// Höchste bisher angenommene Sequenznummer.
    last_seq: Option<u64>,
}

impl JitterBuffer {
    pub fn new(target_ms: u32, max_ms: u32) -> Self {
        let target_packets = target_ms.div_ceil(PACKET_MS).max(1) as usize;
        let max_packets = ((max_ms / PACKET_MS) as usize).max(target_packets);
        Self {
            queue: VecDeque::with_capacity(max_packets + 1),
            target_packets,
            max_packets,
            playing: false,
            misses: 0,
            last_seq: None,
        }
    }

    /// Nimmt ein Paket an. `seq` vergibt der Empfang fortlaufend; doppelte oder ältere
    /// Nummern werden verworfen.
    pub fn push(&mut self, seq: u64, pkt: Vec<u8>) {
        if self.last_seq.is_some_and(|last| seq <= last) {
            return;
        }
        self.last_seq = Some(seq);
        self.queue.push_back(pkt);
        while self.queue.len() > self.max_packets {
            self.queue.pop_front();
        }
    }

    /// Liefert, was im nächsten 20-ms-Takt abgespielt wird.
    pub fn pop(&mut self) -> Popped {
        if !self.playing {
            if self.queue.len() < self.target_packets {
                return Popped::Silence;
            }
            self.playing = true;
            self.misses = 0;
        }
        if let Some(pkt) = self.queue.pop_front() {
            self.misses = 0;
            return Popped::Packet(pkt);
        }
        self.misses += 1;
        if self.misses <= MAX_CONCEAL {
            Popped::Conceal
        } else {
            self.playing = false;
            Popped::Silence
        }
    }

    /// Verwirft alles Gepufferte (Server-Nachricht `stop_playback`).
    pub fn stop_playback(&mut self) {
        self.queue.clear();
        self.playing = false;
        self.misses = 0;
    }

    /// Gepufferte Dauer in Millisekunden.
    pub fn fill_ms(&self) -> u32 {
        self.queue.len() as u32 * PACKET_MS
    }
}

impl Default for JitterBuffer {
    /// 60 ms Vorpuffer, höchstens 120 ms.
    fn default() -> Self {
        Self::new(60, 120)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(i: u64) -> Vec<u8> {
        vec![i as u8]
    }

    #[test]
    fn jitter_prebuffers_to_target() {
        let mut jb = JitterBuffer::default();
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(0, pkt(0));
        jb.push(1, pkt(1));
        // 40 ms reichen noch nicht.
        assert_eq!(jb.pop(), Popped::Silence);
        assert_eq!(jb.fill_ms(), 40);
        jb.push(2, pkt(2));
        assert_eq!(jb.pop(), Popped::Packet(pkt(0)));
        // Einmal gestartet, wird auch unter dem Ziel weitergespielt.
        assert_eq!(jb.pop(), Popped::Packet(pkt(1)));
        jb.push(3, pkt(3));
        assert_eq!(jb.pop(), Popped::Packet(pkt(2)));
        assert_eq!(jb.pop(), Popped::Packet(pkt(3)));
    }

    #[test]
    fn jitter_conceals_then_silence() {
        let mut jb = JitterBuffer::default();
        for i in 0..3 {
            jb.push(i, pkt(i));
        }
        for i in 0..3 {
            assert_eq!(jb.pop(), Popped::Packet(pkt(i)));
        }
        for _ in 0..3 {
            assert_eq!(jb.pop(), Popped::Conceal);
        }
        assert_eq!(jb.pop(), Popped::Silence);
        assert_eq!(jb.pop(), Popped::Silence);
        // Das Vorpuffern beginnt neu: ein Paket allein startet nicht.
        jb.push(3, pkt(3));
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(4, pkt(4));
        jb.push(5, pkt(5));
        assert_eq!(jb.pop(), Popped::Packet(pkt(3)));
    }

    #[test]
    fn jitter_conceal_counter_resets_after_packet() {
        let mut jb = JitterBuffer::default();
        for i in 0..3 {
            jb.push(i, pkt(i));
        }
        for i in 0..3 {
            assert_eq!(jb.pop(), Popped::Packet(pkt(i)));
        }
        assert_eq!(jb.pop(), Popped::Conceal);
        assert_eq!(jb.pop(), Popped::Conceal);
        jb.push(3, pkt(3));
        assert_eq!(jb.pop(), Popped::Packet(pkt(3)));
        for _ in 0..3 {
            assert_eq!(jb.pop(), Popped::Conceal);
        }
        assert_eq!(jb.pop(), Popped::Silence);
    }

    #[test]
    fn jitter_drops_oldest_over_max() {
        let mut jb = JitterBuffer::default();
        for i in 0..10 {
            jb.push(i, pkt(i));
        }
        assert_eq!(jb.fill_ms(), 120);
        // Die vier ältesten sind weg.
        for i in 4..10 {
            assert_eq!(jb.pop(), Popped::Packet(pkt(i)));
        }
        assert_eq!(jb.pop(), Popped::Conceal);
    }

    #[test]
    fn jitter_ignores_duplicate_and_old_seq() {
        let mut jb = JitterBuffer::default();
        for i in 0..3 {
            jb.push(i, pkt(i));
        }
        jb.push(1, pkt(99));
        assert_eq!(jb.fill_ms(), 60);
        assert_eq!(jb.pop(), Popped::Packet(pkt(0)));
    }

    #[test]
    fn jitter_stop_playback_clears() {
        let mut jb = JitterBuffer::default();
        for i in 0..5 {
            jb.push(i, pkt(i));
        }
        assert_eq!(jb.pop(), Popped::Packet(pkt(0)));
        jb.stop_playback();
        assert_eq!(jb.fill_ms(), 0);
        // Kein PLC nach bewusstem Abbruch, sondern Stille und neues Vorpuffern.
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(5, pkt(5));
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(6, pkt(6));
        jb.push(7, pkt(7));
        assert_eq!(jb.pop(), Popped::Packet(pkt(5)));
    }
}
