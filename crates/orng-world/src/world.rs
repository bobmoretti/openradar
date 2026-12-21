use std::collections::VecDeque;

use orng_acmi::{Extra, Fields, Global, Numbers, ObjectId, OwnedRecord, Record, unescape};

use crate::{
    Entities, Interner, Kind, Kinematics, Projection, Sym, TrailHistory,
    entities::{HAS_HEADING, HAS_UV},
};

/// Recording-wide values from the global object.
#[derive(Debug, Clone, Default)]
pub struct Globals {
    pub reference_lon: Option<f64>,
    pub reference_lat: Option<f64>,
    pub reference_time: Sym,
    pub data_recorder: Sym,
    pub file_version: Sym,
}

/// Running totals, for tests and the inspector.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub frames: u64,
    pub updates: u64,
    pub created: u64,
    pub removes: u64,
    /// Removal records for object IDs that were not present.
    pub removes_unknown: u64,
    pub events: u64,
    pub malformed_fields: u64,
    /// Spherical objects placed around the first one seen because the recording has no
    /// reference point.
    pub projection_fallbacks: u64,
}

#[derive(Debug, Clone)]
pub struct EventLog {
    pub time: f64,
    pub name: Sym,
    pub objects: Vec<ObjectId>,
    pub text: Sym,
}

const EVENT_HISTORY: usize = 64;

/// Battlefield state at the current recording time.
#[derive(Debug, Clone, Default)]
pub struct World {
    pub(crate) entities: Entities,
    strings: Interner,
    time: f64,
    globals: Globals,
    stats: Stats,
    projection: Option<Projection>,
    lock_edges: Vec<(u32, u32)>,
    locks_stale: bool,
    events: VecDeque<EventLog>,
    trails: TrailHistory,
    /// Optional per-frame interpolated/extrapolated kinematics (1:1 with `entities.kinematics()`).
    /// Empty unless motion smoothing is active, so headless indexing and keyframe clones pay zero
    /// heap cost.
    pub(crate) display_kin: Vec<Kinematics>,
    /// Continuous render timestamp corresponding to `display_kin`, or `None` when unsmoothed.
    pub(crate) display_time: Option<f64>,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entities(&self) -> &Entities {
        &self.entities
    }

    pub fn strings(&self) -> &Interner {
        &self.strings
    }

    pub fn str(&self, sym: Sym) -> &str {
        self.strings.get(sym)
    }

    /// Seconds since the recording's reference time.
    pub fn time(&self) -> f64 {
        self.time
    }

    /// Continuous display timestamp (seconds) matching [`Self::display_kinematics`], falling back
    /// to [`Self::time`] when motion smoothing is inactive.
    #[inline]
    pub fn display_time(&self) -> f64 {
        self.display_time.unwrap_or(self.time)
    }

    /// Smoothed kinematics for rendering, labels, clustering, and picking (1:1 row-indexed with
    /// `self.entities().kinematics()`). Falls back to authoritative kinematics when smoothing is
    /// inactive.
    #[inline]
    pub fn display_kinematics(&self) -> &[Kinematics] {
        if self.display_kin.len() == self.entities.len() {
            &self.display_kin
        } else {
            self.entities.kinematics()
        }
    }

    #[inline]
    pub(crate) fn projection(&self) -> Option<Projection> {
        self.projection
    }

    pub fn globals(&self) -> &Globals {
        &self.globals
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Most recent events, oldest first.
    pub fn events(&self) -> &VecDeque<EventLog> {
        &self.events
    }

    /// Rolling horizontal position history for active airborne and missile tracks.
    pub fn trails(&self) -> &TrailHistory {
        &self.trails
    }

    /// Marks all change tracking as consumed.
    pub fn clear_dirty(&mut self) {
        self.entities.dirty.clear();
    }

    /// `(source row, target row)` for every lock whose target exists. Rebuilt only after locks,
    /// creations or removals changed something.
    pub fn lock_edges(&mut self) -> &[(u32, u32)] {
        if self.locks_stale {
            self.lock_edges.clear();
            let e = &self.entities;
            for (src, targets) in e.locks().iter().enumerate() {
                for target in targets.iter().filter(|t| t.0 != 0) {
                    if let Some(dst) = e.row_of(*target) {
                        self.lock_edges.push((src as u32, dst as u32));
                    }
                }
            }
            self.locks_stale = false;
        }
        &self.lock_edges
    }

    pub fn apply(&mut self, record: &Record) {
        match record {
            Record::Header { key, value } => self.header(key, value),
            Record::Frame(t) => self.frame(*t),
            Record::Remove(id) => self.remove(*id),
            Record::Global(g) => self.global(g),
            Record::Update(id, d) => self.update(*id, d.present, &d.num, d.extra(), d.malformed),
        }
    }

    pub fn apply_owned(&mut self, record: &OwnedRecord) {
        match record {
            OwnedRecord::Header { key, value } => self.header(key, value),
            OwnedRecord::Frame(t) => self.frame(*t),
            OwnedRecord::Remove(id) => self.remove(*id),
            OwnedRecord::Global(g) => self.global(g),
            OwnedRecord::Update(id, d) => self.update(*id, d.present, &d.num, d.extra(), d.malformed),
        }
    }

    fn header(&mut self, key: &str, value: &str) {
        if key == "FileVersion" {
            self.globals.file_version = self.strings.intern(value);
        }
    }

    fn frame(&mut self, t: f64) {
        self.time = t;
        self.stats.frames += 1;
        self.trails.maybe_prune(t);
    }

    fn remove(&mut self, id: ObjectId) {
        self.stats.removes += 1;
        self.trails.remove(id);
        if self.entities.remove(id) {
            self.locks_stale = true;
        } else {
            self.stats.removes_unknown += 1;
        }
    }

    fn global<S: AsRef<str>>(&mut self, g: &Global<S>) {
        self.stats.malformed_fields += g.malformed as u64;
        if g.reference_lon.is_some() {
            self.globals.reference_lon = g.reference_lon;
        }
        if g.reference_lat.is_some() {
            self.globals.reference_lat = g.reference_lat;
        }
        if let Some(t) = &g.reference_time {
            self.globals.reference_time = self.strings.intern(t.as_ref());
        }
        if let Some(r) = &g.data_recorder {
            self.globals.data_recorder = self.strings.intern(r.as_ref());
        }
        if let Some(e) = &g.event {
            self.stats.events += 1;
            if self.events.len() == EVENT_HISTORY {
                self.events.pop_front();
            }
            let log = EventLog {
                time: self.time,
                name: self.strings.intern(e.name.as_ref()),
                objects: e.object_ids().collect(),
                text: self.strings.intern(&unescape(e.text.as_ref())),
            };
            self.events.push_back(log);
        }
    }

    fn update<S: AsRef<str>>(
        &mut self,
        id: ObjectId,
        present: Fields,
        n: &Numbers,
        extra: Option<&Extra<S>>,
        malformed: u8,
    ) {
        self.stats.updates += 1;
        self.stats.malformed_fields += malformed as u64;
        let (row, created) = self.entities.get_or_insert(id);
        if created {
            self.stats.created += 1;
            self.locks_stale = true;
        }
        let e = &mut self.entities;

        // Apply flight parameters.
        let f = &mut e.flight[row];
        let set = |field: Fields, dst: &mut f32, v: f32| {
            if present.contains(field) {
                *dst = v;
            }
        };
        set(Fields::AOA, &mut f.aoa, n.aoa);
        set(Fields::AOS, &mut f.aos, n.aos);
        set(Fields::IAS, &mut f.ias, n.ias);
        set(Fields::TAS, &mut f.tas, n.tas);
        set(Fields::MACH, &mut f.mach, n.mach);
        set(Fields::FUEL_WEIGHT, &mut f.fuel_weight, n.fuel_weight);
        set(Fields::HEALTH, &mut f.health, n.health);
        set(Fields::ROLL, &mut f.roll, n.roll);
        set(Fields::PITCH, &mut f.pitch, n.pitch);
        set(Fields::YAW, &mut f.yaw, n.yaw);
        if present.contains(Fields::LON) {
            f.lon = self.globals.reference_lon.unwrap_or(0.0) + n.lon;
        }
        if present.contains(Fields::LAT) {
            f.lat = self.globals.reference_lat.unwrap_or(0.0) + n.lat;
        }
        let (lon, lat) = (f.lon, f.lat);

        // Prefer U/V positions. Project longitude and latitude for objects without U/V.
        let k = &mut e.kin[row];
        let flags = &mut e.flags[row];
        let mut moved = false;
        let mut pos_updated = false;
        if present.intersects(Fields::U | Fields::V) {
            *flags |= HAS_UV;
            if present.contains(Fields::U) {
                k.pos[0] = n.u as f32;
            }
            if present.contains(Fields::V) {
                k.pos[1] = n.v as f32;
            }
            moved = true;
            pos_updated = true;
        } else if *flags & HAS_UV == 0 && present.intersects(Fields::LON | Fields::LAT) {
            let projection = *self.projection.get_or_insert_with(|| {
                match (self.globals.reference_lon, self.globals.reference_lat) {
                    (Some(lon0), Some(lat0)) => Projection::new(lon0, lat0),
                    _ => {
                        log::warn!(
                            "recording has no ReferenceLongitude/Latitude; centering the map on object {id}"
                        );
                        self.stats.projection_fallbacks += 1;
                        Projection::new(lon, lat)
                    }
                }
            });
            let [x, y] = projection.project(lon, lat);
            k.pos = [x as f32, y as f32];
            moved = true;
            pos_updated = true;
        }
        if present.contains(Fields::ALT) {
            k.alt = n.alt;
            moved = true;
        }
        if present.contains(Fields::HEADING) {
            *flags |= HAS_HEADING;
            k.heading = n.heading;
            moved = true;
        } else if present.contains(Fields::YAW) && *flags & HAS_HEADING == 0 {
            // Spherical-world objects have no heading field; yaw is their heading.
            k.heading = n.yaw;
            moved = true;
        }
        if present.contains(Fields::CAS) {
            k.cas = n.cas;
            moved = true;
        }
        if moved {
            e.dirty.kin.insert(row);
        }

        // Apply text properties and target locks.
        let mut kind_changed = false;
        if let Some(extra) = extra {
            let strings = &mut self.strings;
            let mut intern = |s: &Option<S>, dst: &mut Sym| {
                if let Some(s) = s {
                    *dst = strings.intern(&unescape(s.as_ref()));
                }
            };
            let t = &extra.text;
            let m = &mut e.meta[row];
            intern(&t.name, &mut m.name);
            intern(&t.pilot, &mut m.pilot);
            intern(&t.callsign, &mut m.callsign);
            intern(&t.group, &mut m.group);
            intern(&t.country, &mut m.country);
            intern(&t.type_tags, &mut m.type_tags);
            let v = &mut e.visual[row];
            let before = *v;
            intern(&t.coalition, &mut v.coalition);
            intern(&t.color, &mut v.color);
            if t.type_tags.is_some() {
                v.kind = Kind::from_tags(self.strings.get(m.type_tags));
                kind_changed = v.kind != before.kind;
            }
            if *v != before {
                e.dirty.visual.insert(row);
            }

            let locks = extra.locks;
            if locks.present != 0 {
                for (i, target) in locks.targets.iter().enumerate() {
                    if locks.present & (1 << i) != 0 {
                        e.locks[row][i] = *target;
                    }
                }
                e.dirty.locks.insert(row);
                self.locks_stale = true;
            }
        }

        if pos_updated || kind_changed {
            let kind = e.visual[row].kind;
            let pos = e.kin[row].pos;
            self.trails.record(id, kind, self.time, pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use orng_acmi::parse_line;

    use super::*;

    fn feed(world: &mut World, lines: &str) {
        for line in lines.lines() {
            if let Some(rec) = parse_line(line).unwrap() {
                world.apply(&rec);
                // The queued path must behave identically.
                let mut copy = world.clone();
                copy.apply_owned(&rec.to_owned());
            }
        }
    }

    #[test]
    fn deltas_create_update_remove() {
        let mut w = World::new();
        feed(
            &mut w,
            "#1\n\
             a1,T=1|2|3000|0|0|10|500|600|20,Type=Air+FixedWing,Name=F-16,Coalition=Blue,CAS=200\n\
             a1,T=||||||510||,AOA=4\n",
        );
        let e = w.entities();
        let row = e.row_of(ObjectId(0xa1)).unwrap();
        assert_eq!(e.kinematics()[row].pos, [510.0, 600.0]);
        assert_eq!(e.kinematics()[row].alt, 3000.0);
        assert_eq!(e.kinematics()[row].heading, 20.0);
        assert_eq!(e.kinematics()[row].cas, 200.0);
        assert_eq!(e.flight()[row].aoa, 4.0);
        assert!(e.visual()[row].kind.contains(Kind::FIXED_WING));
        assert_eq!(w.str(e.meta()[row].name), "F-16");
        assert_eq!(w.str(e.visual()[row].coalition), "Blue");
        assert_eq!(w.time(), 1.0);

        feed(&mut w, "-a1\n-ff\n");
        assert!(w.entities().is_empty());
        assert_eq!(w.stats().removes, 2);
        assert_eq!(w.stats().removes_unknown, 1);
    }

    #[test]
    fn dirty_groups() {
        let mut w = World::new();
        feed(&mut w, "a1,T=|||||||||,Type=Air+FixedWing\nb2,T=1|2|3|4|5\n");
        w.clear_dirty();
        feed(&mut w, "a1,AOA=3\n");
        assert!(w.entities().dirty().kin.is_empty(), "cold field only");
        feed(&mut w, "b2,T=||||9\n");
        assert_eq!(w.entities().dirty().kin.iter().collect::<Vec<_>>(), [1]);
        assert!(w.entities().dirty().visual.is_empty());
        feed(&mut w, "a1,Type=Air+FixedWing\n");
        assert!(w.entities().dirty().visual.is_empty(), "unchanged type isn't a change");
        feed(&mut w, "a1,Coalition=Red\n");
        assert_eq!(w.entities().dirty().visual.iter().collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn locks_resolve_when_target_appears() {
        let mut w = World::new();
        feed(&mut w, "a1,T=1|2|3|4|5,LockedTarget=b2\n");
        assert!(w.lock_edges().is_empty());
        feed(&mut w, "b2,T=1|2|3|4|5\n");
        assert_eq!(w.lock_edges(), [(0, 1)]);
        feed(&mut w, "a1,LockedTarget=0\n");
        assert!(w.lock_edges().is_empty());
        feed(&mut w, "a1,LockedTarget2=b2\n-b2\n");
        assert!(w.lock_edges().is_empty());
    }

    #[test]
    fn spherical_objects_are_projected_around_reference() {
        let mut w = World::new();
        feed(&mut w, "0,ReferenceLongitude=127,ReferenceLatitude=37\nc3,T=0|0.5|1000|0|0|90\n");
        let e = w.entities();
        let k = e.kinematics()[0];
        assert!(k.pos[0].abs() < 0.5 && (k.pos[1] - 55_597.0).abs() < 1.0, "{:?}", k.pos);
        assert_eq!(k.heading, 90.0, "yaw stands in for heading");
        assert_eq!((e.flight()[0].lon, e.flight()[0].lat), (127.0, 37.5));
        assert_eq!(w.stats().projection_fallbacks, 0);
    }

    #[test]
    fn spherical_without_reference_falls_back_to_first_object() {
        let mut w = World::new();
        feed(&mut w, "c3,T=10|20|0\nc4,T=10|21|0\n");
        let k = w.entities().kinematics();
        assert_eq!(k[0].pos, [0.0, 0.0]);
        assert!((k[1].pos[1] - 111_195.0).abs() < 1.0, "{:?}", k[1].pos);
        assert_eq!(w.stats().projection_fallbacks, 1);
    }

    #[test]
    fn events_are_logged() {
        let mut w = World::new();
        feed(&mut w, "#5\n0,Event=LeftArea|3f8|\n");
        let ev = &w.events()[0];
        assert_eq!((w.str(ev.name), ev.objects.as_slice(), ev.time), ("LeftArea", &[ObjectId(0x3f8)][..], 5.0));
        assert_eq!(w.stats().events, 1);
    }
}
