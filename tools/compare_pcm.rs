//! Compare two in-memory, single-threaded paths, not total player CPU load.
//! See docs/engineering-review.md for the rustc command.
#![allow(dead_code)]

mod old {
    include!(env!("SONATA_BASE_RING"));
}
#[path = "../crates/audio/src/output.rs"]
mod output;
#[path = "../crates/audio/src/ring.rs"]
mod ring;

use std::hint::black_box;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

fn main() {
    let original = old::PcmRingBuffer::new(192_000);
    let gain = Arc::new(AtomicU32::new(0.8f32.to_bits()));
    let out = output::Output::new(48_000, 2, Arc::new(output::Controls::new(gain.clone(), 0)));
    let block = [0.7f32; 1024];
    let mut data = [0.0f32; 1024];
    let mut scratch = Vec::<f32>::with_capacity(8192);
    let pre = [0.2; 16_000];
    original.push_slice(&pre);
    out.ring.push_slice(&pre);
    let iterations = 70_000;
    for _ in 0..7 {
        let t = Instant::now();
        for _ in 0..iterations {
            original.push_slice(black_box(&block));
            let volume = f32::from_bits(gain.load(Ordering::Relaxed));
            scratch.resize(data.len(), 0.0);
            original.pop_into(&mut scratch);
            for (d, s) in data.iter_mut().zip(scratch.iter()) {
                *d = (s * volume).clamp(-1.0, 1.0);
            }
            black_box(&data);
        }
        let before = t.elapsed().as_nanos() / iterations;
        let t = Instant::now();
        for _ in 0..iterations {
            out.ring.push_slice(black_box(&block));
            out.render(&mut data, |x| x, Duration::ZERO);
            black_box(&data);
        }
        let after = t.elapsed().as_nanos() / iterations;
        println!("original {before} ns, revised {after} ns");
    }
    assert_eq!(out.underruns.load(Ordering::Relaxed), 0);
}
