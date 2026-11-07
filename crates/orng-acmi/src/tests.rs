use super::*;

fn update(line: &str) -> (ObjectId, Delta<'_>) {
    match parse_line(line).unwrap().unwrap() {
        Record::Update(id, d) => (id, d),
        other => panic!("expected update, got {other:?}"),
    }
}

fn global(line: &str) -> Global<&str> {
    match parse_line(line).unwrap().unwrap() {
        Record::Global(g) => g,
        other => panic!("expected global, got {other:?}"),
    }
}

#[test]
fn simple_records() {
    assert_eq!(parse_line("#12.5").unwrap(), Some(Record::Frame(12.5)));
    assert_eq!(parse_line("-3f800008266").unwrap(), Some(Record::Remove(ObjectId(0x3f800008266))));
    assert_eq!(
        parse_line("\u{feff}FileType=text/acmi/tacview\r").unwrap(),
        Some(Record::Header {
            key: "FileType",
            value: "text/acmi/tacview"
        })
    );
    assert_eq!(parse_line("").unwrap(), None);
    assert_eq!(parse_line("// a comment").unwrap(), None);
    assert_eq!(parse_line("#abc"), Err(ParseError::BadFrameTime));
    assert_eq!(parse_line("-xyz"), Err(ParseError::BadObjectId));
    assert_eq!(parse_line("zz,T=1|2|3"), Err(ParseError::BadObjectId));
}

#[test]
fn full_bms_update() {
    let (id, d) = update(
        "9341,T=6.852304|7.270763|4572.13|-4.2|3.5|-161.8|701491.99|679328.81|-155.7,Health=1.00,\
         Type=Air+FixedWing,Name=F-16CM-52,Pilot=Falcon42,Coalition=Bosnia,Color=Cyan,LockedTarget=0,\
         FuelWeight=2704,AOA=3.3,AOS=0.0,IAS=188,CAS=188,Mach=0.72,LongitudinalGForce=-0.3",
    );
    assert_eq!(id, ObjectId(0x9341));
    assert_eq!(d.malformed, 0);
    let n = d.num;
    assert_eq!((n.lon, n.lat, n.u, n.v), (6.852304, 7.270763, 701491.99, 679328.81));
    assert_eq!((n.alt, n.roll, n.pitch, n.yaw, n.heading), (4572.13, -4.2, 3.5, -161.8, -155.7));
    assert_eq!((n.fuel_weight, n.cas, n.mach), (2704.0, 188.0, 0.72));
    let t = &d.extra.text;
    assert_eq!(t.type_tags, Some("Air+FixedWing"));
    assert_eq!(t.pilot, Some("Falcon42"));
    assert_eq!(d.extra.locks.present, 1);
    assert_eq!(d.extra.locks.targets[0], ObjectId(0));
    for f in [Fields::U, Fields::HEADING, Fields::NAME, Fields::LOCKS, Fields::HEALTH] {
        assert!(d.present.contains(f), "{f:?}");
    }
    assert!(!d.present.contains(Fields::TAS));
}

#[test]
fn empty_components_are_unchanged() {
    let (_, d) = update("a1,T=|||1.5||||200|");
    assert_eq!(d.present, Fields::ROLL | Fields::V);
    assert_eq!(d.num.roll, 1.5);
    assert_eq!(d.num.v, 200.0);
    assert!(d.extra().is_none());

    let (_, d) = update("a1,CAS=,AOA=2");
    assert_eq!(d.present, Fields::AOA);
}

#[test]
fn t_forms() {
    let (_, d) = update("1,T=1|2|3");
    assert_eq!(d.present, Fields::LON | Fields::LAT | Fields::ALT);
    let (_, d) = update("1,T=1|2|3|4|5");
    assert_eq!(d.present, Fields::LON | Fields::LAT | Fields::ALT | Fields::U | Fields::V);
    assert_eq!((d.num.u, d.num.v), (4.0, 5.0));
    let (_, d) = update("1,T=1|2|3|4|5|6");
    assert_eq!(
        d.present,
        Fields::LON | Fields::LAT | Fields::ALT | Fields::ROLL | Fields::PITCH | Fields::YAW
    );
    assert_eq!(d.num.yaw, 6.0);

    // BMS bullseye: 5-component form with a trailing separator.
    let (_, d) = update("7fffffffffffffff,T=2.825928|4.958784|6096|312418.09|463378.53|");
    assert_eq!(d.present, Fields::LON | Fields::LAT | Fields::ALT | Fields::U | Fields::V);
    assert_eq!((d.num.u, d.num.v), (312418.09, 463378.53));
    // A real 6-component update with yaw unchanged is still attitude.
    let (_, d) = update("1,T=1|2|3|-4.5|10|");
    assert_eq!(
        d.present,
        Fields::LON | Fields::LAT | Fields::ALT | Fields::ROLL | Fields::PITCH
    );

    for bad in ["1,T=1|2","1,T=1|2|3|4", "1,T=1|2|3|4|5|6|7|8|9|10"] {
        let (_, d) = update(bad);
        assert_eq!(d.malformed, 1, "{bad}");
        assert!(d.present.is_empty(), "{bad}");
    }
}

#[test]
fn malformed_fields_are_skipped_individually() {
    let (_, d) = update("1,T=1|x|3,AOA=fast,junk,CAS=100,LockedTarget2=nothex");
    assert_eq!(d.malformed, 4);
    assert_eq!(d.present, Fields::LON | Fields::ALT | Fields::CAS);
}

#[test]
fn locks() {
    let (_, d) = update("1,LockedTarget=ab,LockedTarget3=0,LockedTarget9=ff,LockedTarget10=1");
    let l = d.extra.locks;
    assert_eq!(l.present, 0b10_0000_1001);
    assert_eq!(l.targets[0], ObjectId(0xab));
    assert_eq!(l.targets[3], ObjectId(0));
    assert_eq!(l.targets[9], ObjectId(0xff));
    assert_eq!(d.malformed, 0);
}

#[test]
fn escaped_commas_and_unescape() {
    let (_, d) = update(r"1,Name=Viper\, the first,Pilot=a\\,CAS=5");
    assert_eq!(d.extra.text.name, Some(r"Viper\, the first"));
    assert_eq!(unescape(d.extra.text.name.unwrap()), "Viper, the first");
    // `\\` is an escaped backslash, so the comma after it separates fields.
    assert_eq!(d.extra.text.pilot, Some(r"a\\"));
    assert_eq!(unescape(r"a\\"), r"a\");
    assert!(d.present.contains(Fields::CAS));
    assert!(matches!(unescape("plain"), std::borrow::Cow::Borrowed(_)));
}

#[test]
fn globals_and_events() {
    let g = global("0,ReferenceLongitude=123,ReferenceLatitude=37.5,ReferenceTime=2024-09-16T19:09:36Z");
    assert_eq!(g.reference_lon, Some(123.0));
    assert_eq!(g.reference_lat, Some(37.5));
    assert_eq!(g.reference_time, Some("2024-09-16T19:09:36Z"));

    let e = global("0,Event=LeftArea|3f800008266|").event.unwrap();
    assert_eq!(e.name, "LeftArea");
    assert_eq!(e.object_ids().collect::<Vec<_>>(), [ObjectId(0x3f800008266)]);
    assert_eq!(e.text, "");

    let e = global("0,Event=Destroyed|a1|b2|splash one").event.unwrap();
    assert_eq!(e.object_ids().collect::<Vec<_>>(), [ObjectId(0xa1), ObjectId(0xb2)]);
    assert_eq!(e.text, "splash one");

    let e = global("0,Event=Message|hello").event.unwrap();
    assert_eq!((e.name, e.objects, e.text), ("Message", "", "hello"));

    assert_eq!(global("0,ReferenceLongitude=east").malformed, 1);
}

#[test]
fn owned_records_box_only_extras() {
    let (id, d) = update("1,T=1|2|3|4|5|6|7|8|9");
    let owned = Record::Update(id, d.clone()).to_owned();
    let OwnedRecord::Update(_, od) = &owned else { panic!() };
    assert!(od.extra().is_none());
    assert_eq!(od.num, d.num);

    let (_, d) = update("1,Name=x,LockedTarget=2");
    let od = d.to_owned();
    let extra = od.extra().unwrap();
    assert_eq!(extra.text.name.as_deref(), Some("x"));
    assert_eq!(extra.locks.targets[0], ObjectId(2));

    assert!(std::mem::size_of::<OwnedRecord>() <= 128, "{}", std::mem::size_of::<OwnedRecord>());
}

#[test]
fn lines_join_continuations() {
    let input = "1,Name=first\\\nsecond,CAS=1\r\n#2\n1,Pilot=a\\\\\n#3";
    let mut lines = Lines::new(input.as_bytes());
    let first = lines.next_line().unwrap().unwrap().to_owned();
    assert_eq!(first, "1,Name=first\\\nsecond,CAS=1");
    let (_, d) = update(&first);
    assert_eq!(unescape(d.extra.text.name.unwrap()), "first\nsecond");
    assert_eq!(lines.next_line().unwrap(), Some("#2"));
    // An escaped backslash at the end isn't a continuation.
    assert_eq!(lines.next_line().unwrap(), Some("1,Pilot=a\\\\"));
    assert_eq!(lines.next_line().unwrap(), Some("#3"));
    assert_eq!(lines.next_line().unwrap(), None);
    assert_eq!(lines.line_number(), 5);
}
