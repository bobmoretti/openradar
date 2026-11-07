//! Replays the reference BMS recording (93 minutes, 1.69M lines) and checks the totals against
//! values measured independently from the raw file.

use orng_acmi::{Lines, ObjectId, Record, parse_line};
use orng_world::{Kind, World, source};

const RECORDING: &str = "test/tacview/2024-09-16_19-09-36_converted.zip.acmi";

#[test]
fn replays_reference_recording() {
    let path = orng_assets::fixture(RECORDING);
    let mut lines = Lines::new(source::open(&path).unwrap());
    let mut world = World::new();
    let mut peak = 0;
    let mut parse_errors = 0;
    while let Some(line) = lines.next_line().unwrap() {
        match parse_line(line) {
            Ok(Some(record)) => {
                if let Record::Frame(_) = record {
                    peak = peak.max(world.entities().len());
                }
                world.apply(&record);
            }
            Ok(None) => {}
            Err(_) => parse_errors += 1,
        }
    }
    peak = peak.max(world.entities().len());

    let stats = *world.stats();
    assert_eq!(parse_errors, 0);
    assert_eq!(stats.malformed_fields, 0);
    assert_eq!(stats.frames, 182_213);
    assert_eq!(stats.updates, 1_499_724);
    assert_eq!(stats.created, 2_410, "2,380 distinct ids, 30 of them reused after removal");
    assert_eq!(stats.removes, 2_379);
    assert_eq!(stats.removes_unknown, 0);
    assert_eq!(stats.events, 1_432);
    assert_eq!(stats.projection_fallbacks, 0);
    assert_eq!(peak, 540);

    // Left at the end: the bullseye and 30 parachutists.
    let e = world.entities();
    assert_eq!(e.len(), 31);
    let kinds: Vec<Kind> = e.visual().iter().map(|v| v.kind).collect();
    assert_eq!(kinds.iter().filter(|k| k.contains(Kind::PARACHUTIST)).count(), 30);
    let bull = e.row_of(ObjectId(0x7fff_ffff_ffff_ffff)).expect("bullseye");
    assert!(kinds[bull].contains(Kind::BULLSEYE | Kind::NAVAID));
    assert_eq!(e.kinematics()[bull].pos, [312_418.1, 463_378.53]);
    assert_eq!(e.kinematics()[bull].alt, 6096.0);

    assert_eq!(world.str(world.globals().data_recorder), "Falcon BMS 4.37.4");
    assert_eq!(world.globals().reference_lon, Some(123.0));
}
