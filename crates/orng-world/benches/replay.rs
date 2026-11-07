//! Parse and apply the whole reference recording from memory.
//!
//! `cargo bench -p orng-world`

use std::{hint::black_box, io::Read};

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use orng_acmi::{Lines, parse_line};
use orng_world::{World, source};

fn recording() -> Vec<u8> {
    let path = orng_assets::fixture("test/tacview/2024-09-16_19-09-36_converted.zip.acmi");
    let mut text = Vec::new();
    source::open(&path).unwrap().read_to_end(&mut text).unwrap();
    text
}

fn replay(c: &mut Criterion) {
    let text = recording();
    let mut group = c.benchmark_group("replay");
    group.sample_size(10);
    group.throughput(Throughput::Bytes(text.len() as u64));

    group.bench_function("parse", |b| {
        b.iter(|| {
            let mut lines = Lines::new(text.as_slice());
            while let Some(line) = lines.next_line().unwrap() {
                black_box(parse_line(line).ok());
            }
        })
    });

    group.bench_function("parse_apply", |b| {
        b.iter(|| {
            let mut world = World::new();
            let mut lines = Lines::new(text.as_slice());
            while let Some(line) = lines.next_line().unwrap() {
                if let Ok(Some(record)) = parse_line(line) {
                    world.apply(&record);
                }
            }
            black_box(world.stats().updates)
        })
    });

    // The Session path: parse on the reader thread, copy into an owned record, apply on the
    // owner thread (measured here on one thread, without the queue).
    group.bench_function("parse_owned_apply", |b| {
        b.iter(|| {
            let mut world = World::new();
            let mut lines = Lines::new(text.as_slice());
            while let Some(line) = lines.next_line().unwrap() {
                if let Ok(Some(record)) = parse_line(line) {
                    world.apply_owned(&record.to_owned());
                }
            }
            black_box(world.stats().updates)
        })
    });
    group.finish();
}

criterion_group!(benches, replay);
criterion_main!(benches);
