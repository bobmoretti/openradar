//! Session snapshot published to the TUI.
//! Updated in place to reuse string and vector allocations.

use std::{fmt::Write, time::Duration};

use orng_acmi::ObjectId;
use orng_world::{Dirty, Kind, Session, Stats, Status, TickStats, World};

const FEET_PER_METER: f32 = 3.280_84;
const KNOTS_PER_MPS: f32 = 1.943_844;

#[derive(Debug, Clone, Default)]
pub struct View {
    pub path: String,
    /// Optional custom status box title overriding `"orng replay: <path>"`.
    pub title: Option<String>,
    pub status: Option<Status>,
    pub stats: Stats,
    pub objects: usize,
    pub strings: usize,
    /// Records applied per second over the last publish window.
    pub applied_per_sec: f64,
    pub apply_avg: Duration,
    pub apply_max: Duration,
    /// Rows marked dirty, summed over the ticks of the last window, per group.
    pub dirty: [usize; 3],
    pub ticks: usize,
    pub rows: Vec<Row>,
    pub detail: Option<Detail>,
    pub events: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub id: ObjectId,
    pub kind: Kind,
    pub name: String,
    pub coalition: String,
    pub alt_ft: f32,
    pub cas_kt: f32,
    pub heading: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Detail {
    pub id: ObjectId,
    pub fields: Vec<(&'static str, String)>,
}

/// Per-tick numbers accumulated between publishes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TickWindow {
    ticks: usize,
    applied: usize,
    apply_total: Duration,
    apply_max: Duration,
    dirty: [usize; 3],
}

impl TickWindow {
    pub(crate) fn record(&mut self, tick: TickStats, dirty: &Dirty) {
        self.ticks += 1;
        self.applied += tick.applied;
        self.apply_total += tick.apply_time;
        self.apply_max = self.apply_max.max(tick.apply_time);
        self.dirty[0] += dirty.kin.len();
        self.dirty[1] += dirty.visual.len();
        self.dirty[2] += dirty.locks.len();
    }
}

/// The best available display name: callsign, pilot, name, then type tags.
pub(crate) fn display_name(world: &World, row: usize) -> &str {
    let m = world.entities().meta()[row];
    [m.callsign, m.pilot, m.name, m.type_tags]
        .into_iter()
        .map(|s| world.str(s))
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

pub(crate) fn fill(
    view: &mut View,
    session: &Session,
    selected: Option<ObjectId>,
    window: &TickWindow,
    elapsed: Duration,
) {
    let world = session.world();
    let e = world.entities();
    view.path.clear();
    view.path.push_str(&session.path().to_string_lossy());
    view.status = Some(session.status());
    view.stats = *world.stats();
    view.objects = e.len();
    view.strings = world.strings().len();
    view.applied_per_sec = window.applied as f64 / elapsed.as_secs_f64().max(1e-9);
    view.apply_avg = window.apply_total / (window.ticks.max(1) as u32);
    view.apply_max = window.apply_max;
    view.dirty = window.dirty;
    view.ticks = window.ticks;

    view.rows.resize_with(e.len(), Row::default);
    for (i, row) in view.rows.iter_mut().enumerate() {
        let k = e.kinematics()[i];
        let v = e.visual()[i];
        row.id = e.ids()[i];
        row.kind = v.kind;
        row.name.clear();
        row.name.push_str(display_name(world, i));
        row.coalition.clear();
        row.coalition.push_str(world.str(v.coalition));
        row.alt_ft = k.alt * FEET_PER_METER;
        row.cas_kt = k.cas * KNOTS_PER_MPS;
        row.heading = k.heading.rem_euclid(360.0);
    }

    view.detail = selected.and_then(|id| e.row_of(id)).map(|row| detail(world, row));

    view.events.clear();
    for ev in world.events().iter().rev().take(8) {
        let mut line = format!("{:>9.1}s {}", ev.time, world.str(ev.name));
        for id in &ev.objects {
            let _ = write!(line, " {id}");
        }
        let text = world.str(ev.text);
        if !text.is_empty() {
            let _ = write!(line, " \"{text}\"");
        }
        view.events.push(line);
    }
}

fn detail(world: &World, row: usize) -> Detail {
    let e = world.entities();
    let (k, v, f, m) = (e.kinematics()[row], e.visual()[row], e.flight()[row], e.meta()[row]);
    let s = |sym| world.str(sym).to_owned();
    let locks: Vec<String> = e.locks()[row]
        .iter()
        .filter(|t| t.0 != 0)
        .map(|t| match e.row_of(*t) {
            Some(r) => format!("{t} {}", display_name(world, r)),
            None => format!("{t} (not present)"),
        })
        .collect();
    let mut fields = vec![
        ("id", e.ids()[row].to_string()),
        ("kind", format!("{:?}", v.kind)),
        ("type", s(m.type_tags)),
        ("name", s(m.name)),
        ("pilot", s(m.pilot)),
        ("callsign", s(m.callsign)),
        ("group", s(m.group)),
        ("country", s(m.country)),
        ("coalition", s(v.coalition)),
        ("color", s(v.color)),
        ("locks", if locks.is_empty() { "none".into() } else { locks.join(", ") }),
        ("position", format!("{:.0}, {:.0} m", k.pos[0], k.pos[1])),
        ("lat/lon", format!("{:.5}, {:.5}", f.lat, f.lon)),
        ("altitude", format!("{:.0} ft", k.alt * FEET_PER_METER)),
        ("heading", format!("{:.0}°", k.heading.rem_euclid(360.0))),
        ("roll/pitch/yaw", format!("{:.1} / {:.1} / {:.1}", f.roll, f.pitch, f.yaw)),
        ("CAS / IAS", format!("{:.0} / {:.0} kt", k.cas * KNOTS_PER_MPS, f.ias * KNOTS_PER_MPS)),
        ("Mach", format!("{:.2}", f.mach)),
        ("AOA / AOS", format!("{:.1} / {:.1}", f.aoa, f.aos)),
        ("fuel", format!("{:.0} kg", f.fuel_weight)),
        ("health", format!("{:.2}", f.health)),
    ];
    fields.retain(|(_, value)| !value.is_empty());
    Detail {
        id: e.ids()[row],
        fields,
    }
}
