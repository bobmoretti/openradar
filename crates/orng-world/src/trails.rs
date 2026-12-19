//! Rolling per-entity 2D position history for rendering fading track trails and radar breadcrumbs.
//!
//! Stored inside [`crate::World`] so both live TRTT streams and replay sessions (including
//! keyframe-based scrubbing) automatically maintain accurate trail history.

use std::collections::{HashMap, VecDeque};

use orng_acmi::ObjectId;

use crate::Kind;

/// Maximum trail history retained per active airborne/missile entity (seconds).
pub const MAX_TRAIL_RETENTION_S: f64 = 600.0;

const AIR_SAMPLE_INTERVAL_S: f64 = 2.0;
const MISSILE_SAMPLE_INTERVAL_S: f64 = 0.5;
const AIR_MIN_DIST_SQ_M: f32 = 30.0 * 30.0;
const MISSILE_MIN_DIST_SQ_M: f32 = 10.0 * 10.0;

/// One timestamped horizontal world position (meters) in an entity's history trail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrailSample {
    pub time: f64,
    pub pos: [f32; 2],
}

/// Rolling history of airborne and missile positions keyed by Tacview [`ObjectId`].
#[derive(Debug, Clone, Default)]
pub struct TrailHistory {
    tracks: HashMap<ObjectId, VecDeque<TrailSample>>,
    last_prune_time: f64,
}

impl TrailHistory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether `kind` records trail history (fixed-wing, rotorcraft, or missile).
    pub fn tracks_kind(kind: Kind) -> bool {
        kind.intersects(Kind::FIXED_WING | Kind::ROTORCRAFT | Kind::MISSILE)
    }

    /// Records a position update if the entity is airborne/missile and has elapsed enough time
    /// and distance since its previous sample.
    pub fn record(&mut self, id: ObjectId, kind: Kind, time: f64, pos: [f32; 2]) {
        if !Self::tracks_kind(kind) || !pos[0].is_finite() || !pos[1].is_finite() || !time.is_finite() {
            return;
        }
        let is_missile = kind.contains(Kind::MISSILE);
        let interval = if is_missile {
            MISSILE_SAMPLE_INTERVAL_S
        } else {
            AIR_SAMPLE_INTERVAL_S
        };
        let min_dist_sq = if is_missile {
            MISSILE_MIN_DIST_SQ_M
        } else {
            AIR_MIN_DIST_SQ_M
        };

        let samples = self.tracks.entry(id).or_default();
        if let Some(&last) = samples.back() {
            if time < last.time {
                samples.clear();
                samples.push_back(TrailSample { time, pos });
                return;
            }
            if time - last.time < interval {
                return;
            }
            let dx = pos[0] - last.pos[0];
            let dy = pos[1] - last.pos[1];
            if dx * dx + dy * dy < min_dist_sq {
                return;
            }
        }
        samples.push_back(TrailSample { time, pos });
        prune_deque(samples, time - MAX_TRAIL_RETENTION_S);
    }

    /// Drops an entity's trail when the entity leaves the world.
    pub fn remove(&mut self, id: ObjectId) {
        self.tracks.remove(&id);
    }

    /// Periodically trims samples older than `MAX_TRAIL_RETENTION_S` across all tracks.
    pub fn maybe_prune(&mut self, now: f64) {
        if !now.is_finite() {
            return;
        }
        if now - self.last_prune_time < 30.0 && now >= self.last_prune_time {
            return;
        }
        self.last_prune_time = now;
        let cutoff = now - MAX_TRAIL_RETENTION_S;
        for samples in self.tracks.values_mut() {
            prune_deque(samples, cutoff);
        }
    }

    /// Returns recorded samples (oldest first) for `id`, if any.
    pub fn get(&self, id: ObjectId) -> Option<&VecDeque<TrailSample>> {
        self.tracks.get(&id)
    }

    /// Number of entities currently holding trail samples.
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
}

/// Drops samples strictly older than `cutoff`, keeping one anchor sample at or just before `cutoff`
/// when a newer sample exists so tail interpolation stays smooth.
fn prune_deque(samples: &mut VecDeque<TrailSample>, cutoff: f64) {
    while samples.len() >= 2 && samples[1].time <= cutoff {
        samples.pop_front();
    }
}

/// Linearly interpolates a track's position at `target_time` using `samples` (oldest first)
/// followed by the entity's live `(live_time, live_pos)` endpoint.
/// Returns `None` if `target_time` lies before the first recorded sample.
pub fn sample_position_at(
    samples: &VecDeque<TrailSample>,
    live_pos: [f32; 2],
    live_time: f64,
    target_time: f64,
) -> Option<[f32; 2]> {
    let first = *samples.front()?;
    if target_time < first.time {
        return None;
    }
    if target_time >= live_time {
        return Some(live_pos);
    }

    let last = *samples.back()?;
    if target_time >= last.time {
        return Some(lerp_sample(last, TrailSample { time: live_time, pos: live_pos }, target_time));
    }

    // Binary search via slices of the VecDeque (at most 2 contiguous slices).
    let (a, b) = samples.as_slices();
    let idx = if b.is_empty() || target_time <= a.last().map_or(f64::NEG_INFINITY, |s| s.time) {
        a.partition_point(|s| s.time <= target_time)
    } else {
        a.len() + b.partition_point(|s| s.time <= target_time)
    };
    if idx == 0 {
        return Some(first.pos);
    }
    let p0 = samples[idx - 1];
    let p1 = samples[idx.min(samples.len() - 1)];
    Some(lerp_sample(p0, p1, target_time))
}

fn lerp_sample(a: TrailSample, b: TrailSample, t: f64) -> [f32; 2] {
    let dt = b.time - a.time;
    if dt <= 1e-9 {
        return b.pos;
    }
    let frac = ((t - a.time) / dt).clamp(0.0, 1.0) as f32;
    [
        a.pos[0] + (b.pos[0] - a.pos[0]) * frac,
        a.pos[1] + (b.pos[1] - a.pos[1]) * frac,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_air_and_missiles_skips_ground_and_stationary() {
        let mut h = TrailHistory::new();
        let air = ObjectId(1);
        let sam = ObjectId(2);
        let msl = ObjectId(3);

        h.record(sam, Kind::GROUND | Kind::ANTI_AIRCRAFT, 0.0, [0.0, 0.0]);
        assert!(h.get(sam).is_none());

        // First aircraft sample always recorded.
        h.record(air, Kind::AIR | Kind::FIXED_WING, 0.0, [0.0, 0.0]);
        // Too soon (1s < 2s) -> ignored.
        h.record(air, Kind::AIR | Kind::FIXED_WING, 1.0, [200.0, 0.0]);
        // Stationary (5m < 30m) even after 5s -> ignored.
        h.record(air, Kind::AIR | Kind::FIXED_WING, 5.0, [5.0, 0.0]);
        // Moved 500m after 6s -> recorded.
        h.record(air, Kind::AIR | Kind::FIXED_WING, 6.0, [500.0, 0.0]);
        assert_eq!(h.get(air).unwrap().len(), 2);

        // Missile samples faster (0.5s interval).
        h.record(msl, Kind::WEAPON | Kind::MISSILE, 10.0, [0.0, 0.0]);
        h.record(msl, Kind::WEAPON | Kind::MISSILE, 10.6, [300.0, 0.0]);
        assert_eq!(h.get(msl).unwrap().len(), 2);
    }

    #[test]
    fn prunes_beyond_retention_and_interpolates_positions() {
        let mut h = TrailHistory::new();
        let air = ObjectId(7);
        for i in 0..=400 {
            let t = i as f64 * 2.0; // 0..800s
            h.record(air, Kind::AIR | Kind::FIXED_WING, t, [t as f32 * 100.0, 0.0]);
        }
        let samples = h.get(air).unwrap();
        // Retention is 600s + 1 anchor sample just at/before cutoff (t=200s).
        assert!(samples.front().unwrap().time >= 198.0);
        assert!(samples.front().unwrap().time <= 200.0);
        assert_eq!(samples.back().unwrap().time, 800.0);

        let mid = sample_position_at(samples, [80_100.0, 0.0], 801.0, 501.0).unwrap();
        assert!((mid[0] - 50_100.0).abs() < 1e-2);
        let tail_live = sample_position_at(samples, [80_100.0, 0.0], 801.0, 800.5).unwrap();
        assert!((tail_live[0] - 80_050.0).abs() < 1e-2);
        assert!(sample_position_at(samples, [80_100.0, 0.0], 801.0, 50.0).is_none());
    }
}
