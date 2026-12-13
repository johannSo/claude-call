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
/// Nach einem Leerlauf: Liegt der Füllstand so viele Takte (1 s) in Folge über dem
/// Ziel, wird das älteste Paket verworfen.
const TRIM_AFTER_POPS: u32 = 50;

/// Puffert Pakete, füllt vor dem Abspielen bis `target_ms` und begrenzt auf `max_ms`.
///
/// Nach einem Leerlauf mit PLC kommen die fehlenden Pakete meist gesammelt nach und
/// die Latenz stiege dauerhaft. Deshalb wird dann schrittweise bis `target_ms` gekürzt.
/// Ohne Leerlauf bleibt der Vorlauf des Servers (bis `max_ms`) erhalten.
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
    /// Seit dem letzten Leerlauf noch nicht wieder auf das Ziel geschrumpft.
    trim: bool,
    /// Takte in Folge über dem Ziel, solange `trim` gilt.
    over_target: u32,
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
            trim: false,
            over_target: 0,
        }
    }

    /// Nimmt ein Paket an. `seq` vergibt der Empfang fortlaufend und muss je Strom
    /// streng steigen; doppelte oder ältere Nummern werden verworfen. Für einen neuen
    /// Strom, der wieder bei 0 beginnt, vorher [`reset`](Self::reset) aufrufen.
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
        self.trim_after_underrun();
        if let Some(pkt) = self.queue.pop_front() {
            self.misses = 0;
            return Popped::Packet(pkt);
        }
        self.misses += 1;
        self.trim = true;
        self.over_target = 0;
        if self.misses <= MAX_CONCEAL {
            Popped::Conceal
        } else {
            // Längere Pause (z. B. zwischen zwei Äußerungen): Der nächste Vorlauf des
            // Servers ist ein frischer Anfang und wird nicht gekürzt.
            self.playing = false;
            self.trim = false;
            self.over_target = 0;
            Popped::Silence
        }
    }

    /// Verwirft alles Gepufferte (Server-Nachricht `stop_playback`). Die
    /// Sequenznummern laufen weiter.
    pub fn stop_playback(&mut self) {
        self.queue.clear();
        self.playing = false;
        self.misses = 0;
        self.trim = false;
        self.over_target = 0;
    }

    /// Setzt alles zurück, auch die Sequenznummer (neuer Strom).
    pub fn reset(&mut self) {
        self.stop_playback();
        self.last_seq = None;
    }

    /// Kürzt nach einem Leerlauf schrittweise zurück auf das Ziel.
    fn trim_after_underrun(&mut self) {
        if !self.trim {
            return;
        }
        if self.queue.len() <= self.target_packets {
            self.trim = false;
            self.over_target = 0;
            return;
        }
        self.over_target += 1;
        if self.over_target >= TRIM_AFTER_POPS {
            self.queue.pop_front();
            self.over_target = 0;
        }
    }

    /// Gepufferte Dauer in Millisekunden.
    pub fn fill_ms(&self) -> u32 {
        self.queue.len() as u32 * PACKET_MS
    }
}

impl Default for JitterBuffer {
    /// 60 ms Vorpuffer, höchstens 120 ms. Der Server schickt zu Beginn jeder Äußerung 120 ms
    /// im Voraus (`playbackLead`); eine kleinere Grenze würde jedes Mal den Satzanfang kappen.
    /// Nach einem Leerlauf schrumpft der Puffer wieder auf das Ziel.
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
        for i in 0..4 {
            jb.push(i, pkt(i));
        }
        assert_eq!(jb.pop(), Popped::Packet(pkt(0)));
        jb.stop_playback();
        assert_eq!(jb.fill_ms(), 0);
        // Kein PLC nach bewusstem Abbruch, sondern Stille und neues Vorpuffern.
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(4, pkt(4));
        assert_eq!(jb.pop(), Popped::Silence);
        jb.push(5, pkt(5));
        jb.push(6, pkt(6));
        assert_eq!(jb.pop(), Popped::Packet(pkt(4)));
    }

    /// Nach einem Leerlauf mit PLC kommen die fehlenden Pakete gesammelt nach.
    /// Der Puffer soll danach wieder auf `target_ms` schrumpfen.
    #[test]
    fn jitter_trims_back_to_target_after_underrun() {
        let mut jb = JitterBuffer::default();
        let mut seq = 0;
        for _ in 0..3 {
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        for _ in 0..3 {
            assert!(matches!(jb.pop(), Popped::Packet(_)));
        }
        assert_eq!(jb.pop(), Popped::Conceal);
        for _ in 0..6 {
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        assert_eq!(jb.fill_ms(), 120);
        // Ab jetzt kommt pro Takt genau ein Paket.
        let mut pops = 0;
        while jb.fill_ms() > 60 {
            assert!(matches!(jb.pop(), Popped::Packet(_)));
            jb.push(seq, pkt(seq));
            seq += 1;
            pops += 1;
            assert!(pops <= 400, "Puffer schrumpft nicht: {} ms", jb.fill_ms());
        }
        // Danach bleibt er beim Ziel und spielt ohne Lücke weiter.
        for _ in 0..200 {
            assert!(matches!(jb.pop(), Popped::Packet(_)));
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        assert_eq!(jb.fill_ms(), 60);
    }

    /// Eine Pause zwischen zwei Äußerungen endet in Stille. Der Vorlauf der nächsten
    /// Äußerung (120 ms) darf danach nicht mitten im Satz gekürzt werden.
    #[test]
    fn jitter_no_trim_after_pause_between_utterances() {
        let mut jb = JitterBuffer::default();
        let mut seq = 0;
        for _ in 0..6 {
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        while matches!(jb.pop(), Popped::Packet(_)) {}
        while jb.pop() != Popped::Silence {}
        for _ in 0..6 {
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        for _ in 0..300 {
            assert!(matches!(jb.pop(), Popped::Packet(_)));
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        assert_eq!(jb.fill_ms(), 120);
    }

    /// Ohne Leerlauf bleibt der Vorlauf des Servers (bis `max_ms`) erhalten.
    #[test]
    fn jitter_keeps_lead_without_underrun() {
        let mut jb = JitterBuffer::default();
        let mut seq = 0;
        for _ in 0..6 {
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        for _ in 0..300 {
            assert!(matches!(jb.pop(), Popped::Packet(_)));
            jb.push(seq, pkt(seq));
            seq += 1;
        }
        assert_eq!(jb.fill_ms(), 120);
    }

    #[test]
    fn jitter_reset_forgets_sequence() {
        let mut jb = JitterBuffer::default();
        for i in 10..13 {
            jb.push(i, pkt(i));
        }
        assert_eq!(jb.pop(), Popped::Packet(pkt(10)));
        jb.reset();
        assert_eq!(jb.fill_ms(), 0);
        assert_eq!(jb.pop(), Popped::Silence);
        // Ein neuer Strom darf wieder bei 0 beginnen.
        for i in 0..3 {
            jb.push(i, pkt(i));
        }
        assert_eq!(jb.pop(), Popped::Packet(pkt(0)));
    }
}
