//! Kurzer Rauchtest mit den echten Geräten: 3 s Mikrofon → APM → Lautsprecher mit −20 dB.
//!
//! Nur von Hand starten (`cargo run -p cc-audio --example loopback`), am besten mit
//! Kopfhörern. Die Tests bauen das Beispiel nur.

use std::time::{Duration, Instant};

use cc_audio::apm::BLOCK;
use cc_audio::{Apm, AudioBackend, CpalBackend, RATE, Resampler};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};

/// −20 dB.
const GAIN: f32 = 0.1;
const RUN: Duration = Duration::from_secs(3);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut backend = CpalBackend::new();

    let (mut mic_prod, mut mic_cons) = HeapRb::<f32>::new(96_000).split();
    let in_info = backend.open_input(
        Box::new(move |data| {
            mic_prod.push_slice(data);
        }),
        Box::new(|| eprintln!("Aufnahme: Stream-Fehler")),
    )?;

    let (mut spk_prod, mut spk_cons) = HeapRb::<f32>::new(96_000).split();
    let out_info = backend.open_output(
        Box::new(move |out| {
            let n = spk_cons.pop_slice(out);
            out[n..].fill(0.0);
        }),
        Box::new(|| eprintln!("Wiedergabe: Stream-Fehler")),
    )?;
    println!("Aufnahme {in_info:?}, Wiedergabe {out_info:?}");

    let mut apm = Apm::new(RATE)?;
    apm.set_delay_ms(60);
    let mut to_48k = Resampler::new(in_info.rate, RATE, usize::from(in_info.channels))?;
    let mut to_device = Resampler::new(RATE, out_info.rate, 1)?;
    let channels = usize::from(out_info.channels);
    let mut pending = Vec::new();
    let mut buf = vec![0.0; 96_000];

    let end = Instant::now() + RUN;
    while Instant::now() < end {
        let n = mic_cons.pop_slice(&mut buf);
        pending.extend(to_48k.process(&buf[..n])?);
        let mut out = Vec::new();
        let (blocks, _) = pending.as_chunks::<BLOCK>();
        let full = blocks.len() * BLOCK;
        for chunk in blocks {
            let mut block = *chunk;
            apm.process_capture(&mut block)?;
            block.iter_mut().for_each(|s| *s *= GAIN);
            apm.process_render(&mut block)?;
            out.extend_from_slice(&block);
        }
        pending.drain(..full);
        let device: Vec<f32> = to_device
            .process(&out)?
            .into_iter()
            .flat_map(|s| std::iter::repeat_n(s, channels))
            .collect();
        if spk_prod.vacant_len() >= device.len() {
            spk_prod.push_slice(&device);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    backend.close();
    println!("fertig");
    Ok(())
}
