use crate::{Delta, Event, Fields, Global, ObjectId, ParseError, Record};

/// Parses one logical line (see [`crate::Lines`]). Blank lines and `//` comments give `None`.
///
/// Malformed properties are skipped and counted in `malformed`; only a line whose object id or
/// frame time can't be read is an error.
pub fn parse_line(line: &str) -> Result<Option<Record<'_>>, ParseError> {
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() || line.starts_with("//") {
        return Ok(None);
    }
    match line.as_bytes()[0] {
        b'#' => {
            let t = line[1..].trim().parse().map_err(|_| ParseError::BadFrameTime)?;
            return Ok(Some(Record::Frame(t)));
        }
        b'-' => {
            let id = ObjectId::parse(&line[1..]).ok_or(ParseError::BadObjectId)?;
            return Ok(Some(Record::Remove(id)));
        }
        _ => {}
    }
    for key in ["FileType", "FileVersion"] {
        if let Some(value) = line.strip_prefix(key).and_then(|r| r.strip_prefix('=')) {
            return Ok(Some(Record::Header { key, value }));
        }
    }

    let mut fields = FieldSplit::new(line);
    let id = fields.next().and_then(ObjectId::parse).ok_or(ParseError::BadObjectId)?;
    if id == ObjectId::GLOBAL {
        return Ok(Some(Record::Global(parse_global(fields))));
    }
    Ok(Some(Record::Update(id, parse_delta(fields))))
}

fn parse_delta<'a>(fields: FieldSplit<'a>) -> Delta<'a> {
    let mut d = Delta::default();
    for prop in fields {
        let Some((key, value)) = prop.split_once('=') else {
            d.malformed = d.malformed.saturating_add(1);
            continue;
        };
        let ok = match key {
            "T" => parse_t(value, &mut d),
            "Name" => text(&mut d, Fields::NAME, value, |t| &mut t.name),
            "Pilot" => text(&mut d, Fields::PILOT, value, |t| &mut t.pilot),
            "CallSign" => text(&mut d, Fields::CALLSIGN, value, |t| &mut t.callsign),
            "Group" => text(&mut d, Fields::GROUP, value, |t| &mut t.group),
            "Type" => text(&mut d, Fields::TYPE, value, |t| &mut t.type_tags),
            "Coalition" => text(&mut d, Fields::COALITION, value, |t| &mut t.coalition),
            "Color" => text(&mut d, Fields::COLOR, value, |t| &mut t.color),
            "Country" => text(&mut d, Fields::COUNTRY, value, |t| &mut t.country),
            "AOA" => number(&mut d, Fields::AOA, value, |n| &mut n.aoa),
            "AOS" => number(&mut d, Fields::AOS, value, |n| &mut n.aos),
            "IAS" => number(&mut d, Fields::IAS, value, |n| &mut n.ias),
            "CAS" => number(&mut d, Fields::CAS, value, |n| &mut n.cas),
            "TAS" => number(&mut d, Fields::TAS, value, |n| &mut n.tas),
            "Mach" => number(&mut d, Fields::MACH, value, |n| &mut n.mach),
            "FuelWeight" => number(&mut d, Fields::FUEL_WEIGHT, value, |n| &mut n.fuel_weight),
            "Health" => number(&mut d, Fields::HEALTH, value, |n| &mut n.health),
            _ => match key.strip_prefix("LockedTarget") {
                Some(suffix) => lock(&mut d, suffix, value),
                None => true, // a property orng doesn't use
            },
        };
        if !ok {
            d.malformed = d.malformed.saturating_add(1);
        }
    }
    d
}

fn text<'a>(
    d: &mut Delta<'a>,
    field: Fields,
    value: &'a str,
    slot: impl for<'t> FnOnce(&'t mut crate::Text<&'a str>) -> &'t mut Option<&'a str>,
) -> bool {
    *slot(&mut d.extra.text) = Some(value);
    d.present.insert(field);
    true
}

fn number(
    d: &mut Delta<'_>,
    field: Fields,
    value: &str,
    slot: impl FnOnce(&mut crate::Numbers) -> &mut f32,
) -> bool {
    if value.is_empty() {
        return true; // empty means unchanged
    }
    match value.parse() {
        Ok(v) => {
            *slot(&mut d.num) = v;
            d.present.insert(field);
            true
        }
        Err(_) => false,
    }
}

fn lock(d: &mut Delta<'_>, suffix: &str, value: &str) -> bool {
    let index = match suffix {
        "" => 0,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() && s != "0" => (s.as_bytes()[0] - b'0') as usize,
        _ => return true, // not a lock slot orng knows
    };
    let target = if value.is_empty() || value == "0" {
        ObjectId(0)
    } else {
        match ObjectId::parse(value) {
            Some(id) => id,
            None => return false,
        }
    };
    d.extra.locks.targets[index] = target;
    d.extra.locks.present |= 1 << index;
    d.present.insert(Fields::LOCKS);
    true
}

/// `T=` in one of its four forms:
///
/// | components | layout |
/// |---|---|
/// | 3 | lon, lat, alt |
/// | 5 | lon, lat, alt, u, v |
/// | 6 | lon, lat, alt, roll, pitch, yaw |
/// | 9 | lon, lat, alt, roll, pitch, yaw, u, v, heading |
///
/// Empty components are unchanged. A bad component is skipped; a wrong component count rejects
/// the whole value.
fn parse_t(value: &str, d: &mut Delta<'_>) -> bool {
    let mut parts = [""; 9];
    let mut count = 0;
    for part in value.split('|') {
        if count == parts.len() {
            return false;
        }
        parts[count] = part;
        count += 1;
    }
    // Falcon BMS writes some objects (the bullseye) as `lon|lat|alt|u|v|`: the 5-component form
    // with a trailing separator. Read literally that's roll/pitch of hundreds of thousands of
    // degrees, so when the 4th or 5th value can't be an angle, treat it as U/V.
    if count == 6 && parts[5].trim().is_empty() {
        let not_an_angle = |s: &str| s.trim().parse::<f64>().is_ok_and(|x| x.abs() > 360.0);
        if not_an_angle(parts[3]) || not_an_angle(parts[4]) {
            count = 5;
        }
    }
    let layout: &[Fields] = match count {
        3 => &[Fields::LON, Fields::LAT, Fields::ALT],
        5 => &[Fields::LON, Fields::LAT, Fields::ALT, Fields::U, Fields::V],
        6 => &[Fields::LON, Fields::LAT, Fields::ALT, Fields::ROLL, Fields::PITCH, Fields::YAW],
        9 => &[
            Fields::LON,
            Fields::LAT,
            Fields::ALT,
            Fields::ROLL,
            Fields::PITCH,
            Fields::YAW,
            Fields::U,
            Fields::V,
            Fields::HEADING,
        ],
        _ => return false,
    };
    let mut ok = true;
    for (&field, part) in layout.iter().zip(parts) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Ok(x) = part.parse::<f64>() else {
            ok = false;
            continue;
        };
        let n = &mut d.num;
        match field {
            Fields::LON => n.lon = x,
            Fields::LAT => n.lat = x,
            Fields::U => n.u = x,
            Fields::V => n.v = x,
            Fields::ALT => n.alt = x as f32,
            Fields::ROLL => n.roll = x as f32,
            Fields::PITCH => n.pitch = x as f32,
            Fields::YAW => n.yaw = x as f32,
            Fields::HEADING => n.heading = x as f32,
            _ => unreachable!(),
        }
        d.present.insert(field);
    }
    ok
}

fn parse_global<'a>(fields: FieldSplit<'a>) -> Global<&'a str> {
    let mut g = Global::default();
    for prop in fields {
        let Some((key, value)) = prop.split_once('=') else {
            g.malformed = g.malformed.saturating_add(1);
            continue;
        };
        let float = |malformed: &mut u8| {
            let v = value.trim().parse().ok();
            if v.is_none() {
                *malformed = malformed.saturating_add(1);
            }
            v
        };
        match key {
            "ReferenceLongitude" => g.reference_lon = float(&mut g.malformed).or(g.reference_lon),
            "ReferenceLatitude" => g.reference_lat = float(&mut g.malformed).or(g.reference_lat),
            "ReferenceTime" => g.reference_time = Some(value),
            "DataRecorder" => g.data_recorder = Some(value),
            "Event" => g.event = Some(parse_event(value)),
            _ => {}
        }
    }
    g
}

/// `Name|id|...|text`: the first part is the event name, the last the text, and anything in
/// between the object ids.
fn parse_event(value: &str) -> Event<&str> {
    match (value.find('|'), value.rfind('|')) {
        (Some(first), Some(last)) if first < last => Event {
            name: &value[..first],
            objects: &value[first + 1..last],
            text: &value[last + 1..],
        },
        (Some(first), _) => Event {
            name: &value[..first],
            objects: "",
            text: &value[first + 1..],
        },
        _ => Event {
            name: value,
            objects: "",
            text: "",
        },
    }
}

/// Splits a line on commas that aren't escaped with a backslash.
struct FieldSplit<'a> {
    rest: Option<&'a str>,
    escapes: bool,
}

impl<'a> FieldSplit<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            rest: Some(line),
            escapes: line.contains('\\'),
        }
    }
}

impl<'a> Iterator for FieldSplit<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let rest = self.rest?;
        let end = if self.escapes {
            let bytes = rest.as_bytes();
            let mut backslashes = 0;
            let mut found = None;
            for (i, &b) in bytes.iter().enumerate() {
                if b == b'\\' {
                    backslashes += 1;
                    continue;
                }
                if b == b',' && backslashes % 2 == 0 {
                    found = Some(i);
                    break;
                }
                backslashes = 0;
            }
            found
        } else {
            rest.find(',')
        };
        match end {
            Some(i) => {
                self.rest = Some(&rest[i + 1..]);
                Some(&rest[..i])
            }
            None => {
                self.rest = None;
                Some(rest)
            }
        }
    }
}
