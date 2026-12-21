//! Cache-friendly per-entity lookahead interpolation with short capped extrapolation fallback.
//!
//! Design goals:
//! - Keep [`World`] authoritative and untouched so indexing, seeking, golden tests, and
//!   `orng-inspector` remain bit-exact and zero-overhead.
//! - Separate the 60–240 Hz evaluation hot path from 1–5 Hz telemetry ingest:
//!   - **Hot path**: only actively moving entities live in `active_segs` (32 B each = 2 per 64 B
//!     cache line) + `active_rows` (`u32`). Stationary entities consume 0 bytes and 0 cycles per
//!     render frame. Evaluation is pure sequential FMAs + branchless clamp (no divisions, no trig,
//!     no `exp`, no `HashMap` lookups, no allocations).
//!   - **Cold path**: per-entity state is stored in a flat `Vec<ColdSlot>` indexed directly by
//!     [`Handle`]'s dense slot index, with upcoming lookahead samples stored in a single flat arena
//!     (`sample_pool`) using intrusive `u32` next-links.

use orng_acmi::{Fields, OwnedRecord};

use crate::{
    Handle, Kinematics, Projection, World,
    entities::{BitSet, HAS_HEADING, HAS_UV},
};

const NONE: u32 = u32::MAX;

/// Minimum time span between two samples to form an interpolation segment (seconds).
const MIN_SEGMENT_DT_S: f64 = 1e-3;
/// Maximum reciprocal segment duration (`1 / dt`) allowed to extrapolate past `t1` (`dt >= 50 ms`).
/// Prevents noisy velocity spikes from very short update intervals.
const MAX_EXTRAP_INV_DT: f32 = 20.0;
/// Speed threshold above which a position jump is treated as a teleport/respawn (m/s, ~Mach 15).
const MAX_PLAUSIBLE_SPEED_MPS: f64 = 5_000.0;
/// Minimum squared horizontal displacement (m^2) to activate motion interpolation (1 cm^2).
const MIN_MOVE_DIST_SQ_M: f32 = 1e-4;
/// Minimum heading change (degrees) to activate heading interpolation.
const MIN_TURN_DEG: f32 = 1e-3;
/// Rebase the `f32` epoch whenever `render_time` drifts more than 1 hour from `epoch_time`,
/// keeping sub-millisecond `f32` timestamp precision in multi-hour campaigns.
const EPOCH_REBASE_S: f64 = 3600.0;

/// Hot per-frame interpolation segment for one actively moving entity.
///
/// Exactly 32 bytes (two segments per 64-byte cache line) containing only the values read by the
/// 60–240 Hz evaluation loop.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct InterpSeg {
    /// Segment start world position (meters).
    p0: [f32; 2],
    /// Precomputed displacement `(p1 - p0)` (meters).
    dp: [f32; 2],
    /// Segment start heading (degrees in `[0, 360)`).
    h0: f32,
    /// Precomputed shortest angular delta (degrees in `[-180, 180]`).
    dh: f32,
    /// Segment start time relative to `MotionSmoother::epoch_time` (seconds).
    t0: f32,
    /// Precomputed reciprocal segment duration `1.0 / (t1 - t0)`.
    inv_dt: f32,
}

const _: () = assert!(std::mem::size_of::<InterpSeg>() == 32);

/// One upcoming lookahead sample in `MotionSmoother::sample_pool`.
#[derive(Clone, Copy, Debug)]
struct PendingSample {
    time: f64,
    pos: [f32; 2],
    heading: f32,
    /// Next sample index in `sample_pool` for the same entity, or [`NONE`].
    next: u32,
}

/// Cold per-slot tracking state indexed directly by [`Handle::slot_index`].
/// Never touched during normal 60–240 Hz interpolation frames.
#[derive(Clone, Copy, Debug)]
struct ColdSlot {
    generation: u32,
    /// Index in `active_segs`/`active_rows`/`active_handles`/`active_wake_t`, or [`NONE`].
    active_idx: u32,
    /// Head of intrusive linked list in `sample_pool`, or [`NONE`].
    head: u32,
    /// Tail of intrusive linked list in `sample_pool`, or [`NONE`].
    tail: u32,
    /// Whether this handle is already queued in `pending_arm`.
    queued_arm: bool,
    /// Last known flags (`HAS_UV`, `HAS_HEADING`) at the tail of the lookahead chain.
    last_flags: u8,
    /// End timestamp of the currently armed segment (or last applied world time if inactive).
    seg_end_time: f64,
    /// Running lookahead position (meters) for resolving partial `T=` deltas.
    last_pos: [f32; 2],
    /// Running lookahead heading (degrees) for resolving partial `T=` deltas.
    last_heading: f32,
    /// Running lookahead longitude (degrees) for spherical objects without U/V.
    last_lon: f64,
    /// Running lookahead latitude (degrees) for spherical objects without U/V.
    last_lat: f64,
}

impl Default for ColdSlot {
    fn default() -> Self {
        Self {
            generation: u32::MAX,
            active_idx: NONE,
            head: NONE,
            tail: NONE,
            queued_arm: false,
            last_flags: 0,
            seg_end_time: f64::NEG_INFINITY,
            last_pos: [0.0; 2],
            last_heading: 0.0,
            last_lon: 0.0,
            last_lat: 0.0,
        }
    }
}

/// Cache-oriented motion smoother producing continuous per-frame [`Kinematics`] in
/// `world.display_kin` from discrete Tacview updates + lookahead records.
#[derive(Debug, Default)]
pub struct MotionSmoother {
    // --- Hot evaluation data (read every render frame) ---
    active_segs: Vec<InterpSeg>,
    active_rows: Vec<u32>,

    // --- Cold active metadata (touched only on segment transition or entity removal) ---
    active_handles: Vec<Handle>,
    active_wake_t: Vec<f32>,
    min_wake_t: f32,

    // --- Cold per-slot lookahead state (touched only at 1-5 Hz ingest/sync) ---
    cold_slots: Vec<ColdSlot>,
    sample_pool: Vec<PendingSample>,
    free_samples: Vec<u32>,
    pending_arm: Vec<Handle>,
    new_rows: BitSet,

    epoch_time: f64,
    epoch_set: bool,
    last_eval_time: f64,
    last_created: u64,
    last_removes: u64,
    initialized: bool,
}

impl MotionSmoother {
    pub fn new() -> Self {
        Self {
            min_wake_t: f32::INFINITY,
            last_eval_time: f64::NEG_INFINITY,
            ..Self::default()
        }
    }

    /// Number of entities currently inside the hot `InterpSeg` evaluation array.
    pub fn active_count(&self) -> usize {
        self.active_segs.len()
    }

    /// Resets all interpolation state after a seek, reconnect, or world reset and snaps
    /// `world.display_kin` to the authoritative entity kinematics.
    pub fn reset(&mut self, world: &mut World, render_time: f64) {
        self.active_segs.clear();
        self.active_rows.clear();
        self.active_handles.clear();
        self.active_wake_t.clear();
        self.min_wake_t = f32::INFINITY;
        self.cold_slots.clear();
        self.sample_pool.clear();
        self.free_samples.clear();
        self.pending_arm.clear();
        self.new_rows.clear();

        self.epoch_time = if render_time.is_finite() {
            render_time
        } else {
            0.0
        };
        self.epoch_set = render_time.is_finite();
        self.last_eval_time = render_time;
        self.last_created = world.stats().created;
        self.last_removes = world.stats().removes;
        self.initialized = true;

        self.init_from_world(world, render_time);
    }

    /// Syncs `world.display_kin` and cold slot tracking against any changes applied to `world`
    /// since the previous tick, then seeds newly spawned entities from already-buffered lookahead
    /// records in a single linear pass.
    pub fn sync_world<'a, I>(&mut self, world: &mut World, render_time: f64, lookahead: I)
    where
        I: Iterator<Item = (f64, &'a OwnedRecord)>,
    {
        if !self.initialized {
            self.reset(world, render_time);
            // Seed any existing entities from the lookahead buffer on first initialization.
            if !world.entities().is_empty() {
                for (t, rec) in lookahead {
                    if t > render_time {
                        self.ingest_lookahead(world, t, rec);
                    }
                }
            }
            return;
        }

        let entities_len = world.entities().len();
        let removes = world.stats().removes;
        let created = world.stats().created;
        let has_dirty_kin = !world.entities().dirty().kin.is_empty();

        // Fast path: nothing structurally changed and no kinematics were applied this tick.
        if !has_dirty_kin
            && removes == self.last_removes
            && created == self.last_created
            && world.display_kin.len() == entities_len
        {
            return;
        }

        // 1. Evict removed entities from active_segs (checking generation via Handle::resolve).
        if removes != self.last_removes {
            self.evict_removed(world);
            self.last_removes = removes;
        }

        // 2. Match `world.display_kin` length to `entities.len()`.
        if world.display_kin.len() != entities_len {
            world.display_kin.resize(entities_len, Kinematics::default());
        }

        // 3. Ensure cold_slots covers all live slot indices.
        let slot_count = world.entities().slot_count();
        if self.cold_slots.len() < slot_count {
            self.cold_slots.resize(slot_count, ColdSlot::default());
        }

        let created_any = created != self.last_created;
        if created_any {
            self.new_rows.clear();
            self.last_created = created;
        }

        // 4. Sync only the rows whose kinematics changed (or received a swap-removed entity).
        let world_time = world.time();
        let entities = &world.entities;
        let display_kin = &mut world.display_kin;
        let raw_kin = entities.kinematics();
        let flags = entities.flags();
        let flights = entities.flight();

        for row in entities.dirty().kin.iter() {
            if row >= entities_len {
                continue;
            }
            let handle = entities.handle(row);
            let slot_idx = handle.slot_index();
            let raw = raw_kin[row];

            let prev_gen = self.cold_slots[slot_idx].generation;
            if prev_gen != handle.generation() {
                // Newly created entity (or recycled slot).
                self.reinit_slot(slot_idx, handle, world_time, raw, flags[row], flights[row]);
                display_kin[row] = raw;
                if created_any {
                    self.new_rows.insert(row);
                }
                continue;
            }

            let cold = &mut self.cold_slots[slot_idx];
            if cold.active_idx != NONE {
                // Keep active row index updated across `Entities::swap_remove` moves and sync
                // non-interpolated fields (`alt`, `cas`) without snapping smooth `pos`/`heading`.
                self.active_rows[cold.active_idx as usize] = row as u32;
                let dst = &mut display_kin[row];
                dst.alt = raw.alt;
                dst.cas = raw.cas;
            } else {
                display_kin[row] = raw;
                // Only refresh tail running state if no future samples are already queued ahead.
                if cold.head == NONE {
                    cold.last_pos = raw.pos;
                    cold.last_heading = raw.heading;
                    cold.last_flags = flags[row];
                    cold.last_lon = flights[row].lon;
                    cold.last_lat = flights[row].lat;
                    cold.seg_end_time = world_time;
                }
            }
        }

        // 5. If any entities spawned this tick, seed their future lookahead samples in one pass.
        if created_any && !self.new_rows.is_empty() {
            for (t, rec) in lookahead {
                if t <= render_time {
                    continue;
                }
                let OwnedRecord::Update(id, _) = rec else {
                    continue;
                };
                if let Some(row) = world.entities().row_of(*id)
                    && self.new_rows.contains(row)
                {
                    self.ingest_lookahead(world, t, rec);
                }
            }
        }
    }

    /// Ingests one future (`t > render_time`) record entering the lookahead buffer.
    ///
    /// Cold path (1–5 Hz): ignores non-kinematic updates and entities not yet in `world`.
    pub fn ingest_lookahead(&mut self, world: &World, t: f64, record: &OwnedRecord) {
        if !self.initialized || !t.is_finite() {
            return;
        }
        let OwnedRecord::Update(id, delta) = record else {
            return;
        };
        let kin_mask =
            Fields::U | Fields::V | Fields::LON | Fields::LAT | Fields::HEADING | Fields::YAW;
        if !delta.present.intersects(kin_mask) {
            return;
        }

        let entities = world.entities();
        let Some(row) = entities.row_of(*id) else {
            return;
        };
        let handle = entities.handle(row);
        let slot_idx = handle.slot_index();
        if self.cold_slots.len() <= slot_idx {
            self.cold_slots
                .resize(entities.slot_count().max(slot_idx + 1), ColdSlot::default());
        }

        if self.cold_slots[slot_idx].generation != handle.generation() {
            self.reinit_slot(
                slot_idx,
                handle,
                world.time(),
                entities.kinematics()[row],
                entities.flags()[row],
                entities.flight()[row],
            );
        }

        // Resolve partial `T=` delta against this entity's latest lookahead state.
        let globals = world.globals();
        let present = delta.present;
        let n = &delta.num;

        let cold = &mut self.cold_slots[slot_idx];
        if present.contains(Fields::LON) {
            cold.last_lon = globals.reference_lon.unwrap_or(0.0) + n.lon;
        }
        if present.contains(Fields::LAT) {
            cold.last_lat = globals.reference_lat.unwrap_or(0.0) + n.lat;
        }

        let mut changed = false;
        if present.intersects(Fields::U | Fields::V) {
            cold.last_flags |= HAS_UV;
            if present.contains(Fields::U) {
                cold.last_pos[0] = n.u as f32;
            }
            if present.contains(Fields::V) {
                cold.last_pos[1] = n.v as f32;
            }
            changed = true;
        } else if cold.last_flags & HAS_UV == 0 && present.intersects(Fields::LON | Fields::LAT) {
            let proj = world.projection().or_else(|| {
                match (globals.reference_lon, globals.reference_lat) {
                    (Some(lon0), Some(lat0)) => Some(Projection::new(lon0, lat0)),
                    _ => None,
                }
            });
            if let Some(proj) = proj {
                let [x, y] = proj.project(cold.last_lon, cold.last_lat);
                cold.last_pos = [x as f32, y as f32];
                changed = true;
            }
        }

        if present.contains(Fields::HEADING) {
            cold.last_flags |= HAS_HEADING;
            cold.last_heading = n.heading;
            changed = true;
        } else if present.contains(Fields::YAW) && cold.last_flags & HAS_HEADING == 0 {
            cold.last_heading = n.yaw;
            changed = true;
        }

        if !changed || !cold.last_pos[0].is_finite() || !cold.last_pos[1].is_finite() {
            return;
        }

        let pos = cold.last_pos;
        let heading = normalize_deg(cold.last_heading);
        let tail = cold.tail;
        let active_idx = cold.active_idx;
        let seg_end_time = cold.seg_end_time;

        // Coalesce multiple updates within the same `#t` frame; reject out-of-order past samples.
        if tail != NONE {
            let last_t = self.sample_pool[tail as usize].time;
            if t < last_t {
                return;
            }
            if (t - last_t).abs() < 1e-9 {
                let s = &mut self.sample_pool[tail as usize];
                s.pos = pos;
                s.heading = heading;
                return;
            }
        } else if t <= seg_end_time {
            return;
        }

        let idx = self.alloc_sample(PendingSample {
            time: t,
            pos,
            heading,
            next: NONE,
        });
        let cold = &mut self.cold_slots[slot_idx];
        if cold.tail != NONE {
            self.sample_pool[cold.tail as usize].next = idx;
            cold.tail = idx;
        } else {
            cold.head = idx;
            cold.tail = idx;
        }

        // Wake the entity so `evaluate()` arms or transitions its segment immediately.
        if active_idx == NONE {
            if !cold.queued_arm {
                cold.queued_arm = true;
                self.pending_arm.push(handle);
            }
        } else if seg_end_time <= self.last_eval_time {
            // Currently extrapolating past `seg_end_time`: wake immediately so it steers smoothly
            // onto the newly arrived future sample.
            self.active_wake_t[active_idx as usize] = f32::NEG_INFINITY;
            self.min_wake_t = f32::NEG_INFINITY;
        }
    }

    /// Advances any expired/newly-armed segments and runs the tight L1-resident evaluation loop,
    /// writing smoothed `(pos, heading)` directly into `world.display_kin`.
    pub fn evaluate(&mut self, world: &mut World, render_time: f64, max_extrap_s: f32) {
        if !render_time.is_finite() {
            return;
        }
        if !self.initialized {
            self.reset(world, render_time);
        }

        let entities_len = world.entities.len();
        if world.display_kin.len() != entities_len {
            world.display_kin.clear();
            world
                .display_kin
                .extend_from_slice(world.entities.kinematics());
        }

        // Rebase `epoch_time` occasionally (once per hour) so `f32` relative times stay crisp.
        if !self.epoch_set
            || render_time < self.epoch_time
            || render_time - self.epoch_time > EPOCH_REBASE_S
        {
            self.rebase_epoch(render_time);
        }

        let now_rel = (render_time - self.epoch_time) as f32;
        let max_extrap_s = max_extrap_s.max(0.0);

        // Cold transition path: only runs when an inactive entity got its first future sample
        // or when `render_time` crossed at least one active segment's wake timestamp (1-5 Hz).
        if !self.pending_arm.is_empty() || now_rel >= self.min_wake_t {
            self.advance_segments(world, render_time, now_rel, max_extrap_s);
        }

        // --- HOT 60-240 Hz LOOP ---
        // Sequential read over `active_segs` (32 B/entity) + `active_rows` (4 B/entity).
        // Zero divisions, zero trig, zero exp, zero HashMaps, zero allocations.
        let dst_kin = &mut world.display_kin;
        for (seg, &row) in self.active_segs.iter().zip(&self.active_rows) {
            let extra = if seg.inv_dt <= MAX_EXTRAP_INV_DT {
                max_extrap_s * seg.inv_dt
            } else {
                0.0
            };
            let a = ((now_rel - seg.t0) * seg.inv_dt).clamp(0.0, 1.0 + extra);
            let dst = &mut dst_kin[row as usize];
            dst.pos[0] = seg.p0[0] + seg.dp[0] * a;
            dst.pos[1] = seg.p0[1] + seg.dp[1] * a;
            let mut h = seg.h0 + seg.dh * a;
            if h < 0.0 {
                h += 360.0;
            } else if h >= 360.0 {
                h -= 360.0;
            }
            dst.heading = h;
        }

        world.display_time = Some(render_time);
        self.last_eval_time = render_time;
    }

    fn init_from_world(&mut self, world: &mut World, render_time: f64) {
        let world_time = world.time();
        world.display_time = render_time.is_finite().then_some(render_time);
        let entities = &world.entities;
        let len = entities.len();
        world.display_kin.clear();
        world.display_kin.extend_from_slice(entities.kinematics());

        let slot_count = entities.slot_count();
        self.cold_slots.resize(slot_count, ColdSlot::default());
        let raw_kin = entities.kinematics();
        let flags = entities.flags();
        let flights = entities.flight();

        for row in 0..len {
            let handle = entities.handle(row);
            let slot_idx = handle.slot_index();
            let raw = raw_kin[row];
            self.cold_slots[slot_idx] = ColdSlot {
                generation: handle.generation(),
                active_idx: NONE,
                head: NONE,
                tail: NONE,
                queued_arm: false,
                last_flags: flags[row],
                seg_end_time: world_time,
                last_pos: raw.pos,
                last_heading: raw.heading,
                last_lon: flights[row].lon,
                last_lat: flights[row].lat,
            };
        }
    }

    fn reinit_slot(
        &mut self,
        slot_idx: usize,
        handle: Handle,
        world_time: f64,
        raw: Kinematics,
        flags: u8,
        flight: crate::Flight,
    ) {
        let old = self.cold_slots[slot_idx];
        if old.active_idx != NONE {
            self.deactivate_active(old.active_idx as usize);
        }
        if old.head != NONE {
            self.free_chain(old.head);
        }
        self.cold_slots[slot_idx] = ColdSlot {
            generation: handle.generation(),
            active_idx: NONE,
            head: NONE,
            tail: NONE,
            queued_arm: false,
            last_flags: flags,
            seg_end_time: world_time,
            last_pos: raw.pos,
            last_heading: raw.heading,
            last_lon: flight.lon,
            last_lat: flight.lat,
        };
    }

    fn evict_removed(&mut self, world: &World) {
        let entities = world.entities();
        let mut i = self.active_handles.len();
        while i > 0 {
            i -= 1;
            let handle = self.active_handles[i];
            if entities.resolve(handle).is_none() {
                let slot_idx = handle.slot_index();
                if let Some(cold) = self.cold_slots.get_mut(slot_idx)
                    && cold.generation == handle.generation()
                {
                    let head = cold.head;
                    cold.head = NONE;
                    cold.tail = NONE;
                    cold.active_idx = NONE;
                    cold.queued_arm = false;
                    if head != NONE {
                        self.free_chain(head);
                    }
                }
                self.deactivate_active(i);
            }
        }
        self.recompute_min_wake_t();
    }

    fn advance_segments(
        &mut self,
        world: &mut World,
        render_time: f64,
        now_rel: f32,
        max_extrap_s: f32,
    ) {
        // 1. Advance existing active segments whose wake timestamp has passed.
        let mut i = self.active_segs.len();
        while i > 0 {
            i -= 1;
            if self.active_wake_t[i] > now_rel {
                continue;
            }
            let handle = self.active_handles[i];
            let Some(row) = world.entities().resolve(handle) else {
                self.deactivate_active(i);
                continue;
            };
            self.active_rows[i] = row as u32;
            let slot_idx = handle.slot_index();
            let seg = self.active_segs[i];
            let seg_end_time = self.cold_slots[slot_idx].seg_end_time;

            // If we already evaluated past `seg_end_time` on an earlier frame (extrapolating while
            // waiting for a late sample), start smoothly from the last evaluated display position
            // so there is zero visual snap when the late sample arrives.
            let was_extrapolating =
                self.last_eval_time > seg_end_time && self.cold_slots[slot_idx].head != NONE;
            let mut base_t = seg_end_time;
            let mut base_pos = [seg.p0[0] + seg.dp[0], seg.p0[1] + seg.dp[1]];
            let mut base_hdg = normalize_deg(seg.h0 + seg.dh);

            if was_extrapolating {
                let cur = world.display_kin[row];
                base_t = self.last_eval_time.min(render_time);
                base_pos = cur.pos;
                base_hdg = normalize_deg(cur.heading);
            }

            let next_sample = self.pop_next_future_sample(slot_idx, render_time, &mut base_t, &mut base_pos, &mut base_hdg);

            if let Some(target) = next_sample {
                if let Some(new_seg) = self.build_segment(base_t, base_pos, base_hdg, target) {
                    self.active_segs[i] = new_seg;
                    self.cold_slots[slot_idx].seg_end_time = target.time;
                    self.active_wake_t[i] = (target.time - self.epoch_time) as f32;
                } else {
                    // Stationary or teleport across this interval: park at current base/world pos.
                    world.display_kin[row].pos = base_pos;
                    world.display_kin[row].heading = base_hdg;
                    self.cold_slots[slot_idx].seg_end_time = target.time;
                    self.deactivate_active(i);
                }
                continue;
            }

            // No future sample available yet.
            let can_extrap = max_extrap_s > 0.0
                && seg.inv_dt <= MAX_EXTRAP_INV_DT
                && render_time < seg_end_time + max_extrap_s as f64;
            if can_extrap {
                self.active_wake_t[i] = ((seg_end_time + max_extrap_s as f64) - self.epoch_time) as f32;
            } else {
                // Reached extrapolation cap (or paused): leave at exact capped position and retire
                // from the hot loop until a new future sample arrives.
                let extra = if seg.inv_dt <= MAX_EXTRAP_INV_DT {
                    max_extrap_s * seg.inv_dt
                } else {
                    0.0
                };
                let a = ((now_rel - seg.t0) * seg.inv_dt).clamp(0.0, 1.0 + extra);
                let dst = &mut world.display_kin[row];
                dst.pos[0] = seg.p0[0] + seg.dp[0] * a;
                dst.pos[1] = seg.p0[1] + seg.dp[1] * a;
                dst.heading = normalize_deg(seg.h0 + seg.dh * a);
                self.deactivate_active(i);
            }
        }

        // 2. Arm inactive entities that received a future lookahead sample.
        let mut pending = std::mem::take(&mut self.pending_arm);
        for handle in pending.drain(..) {
            let slot_idx = handle.slot_index();
            let Some(cold) = self.cold_slots.get_mut(slot_idx) else {
                continue;
            };
            if cold.generation != handle.generation() {
                continue;
            }
            cold.queued_arm = false;
            if cold.active_idx != NONE || cold.head == NONE {
                continue;
            }
            let Some(row) = world.entities().resolve(handle) else {
                let head = cold.head;
                cold.head = NONE;
                cold.tail = NONE;
                if head != NONE {
                    self.free_chain(head);
                }
                continue;
            };

            let cur = world.display_kin[row];
            let world_time = world.time();
            let mut base_t = if cold.seg_end_time.is_finite() {
                cold.seg_end_time.max(world_time)
            } else {
                world_time
            };
            if !base_t.is_finite() {
                base_t = render_time;
            }
            let mut base_pos = cur.pos;
            let mut base_hdg = normalize_deg(cur.heading);

            let Some(target) = self.pop_next_future_sample(
                slot_idx,
                render_time,
                &mut base_t,
                &mut base_pos,
                &mut base_hdg,
            ) else {
                world.display_kin[row].pos = base_pos;
                world.display_kin[row].heading = base_hdg;
                self.cold_slots[slot_idx].seg_end_time = base_t;
                continue;
            };

            if let Some(seg) = self.build_segment(base_t, base_pos, base_hdg, target) {
                let idx = self.active_segs.len() as u32;
                self.active_segs.push(seg);
                self.active_rows.push(row as u32);
                self.active_handles.push(handle);
                self.active_wake_t.push((target.time - self.epoch_time) as f32);
                let cold = &mut self.cold_slots[slot_idx];
                cold.active_idx = idx;
                cold.seg_end_time = target.time;
            } else {
                world.display_kin[row].pos = base_pos;
                world.display_kin[row].heading = base_hdg;
                self.cold_slots[slot_idx].seg_end_time = target.time;
            }
        }
        self.pending_arm = pending;

        self.recompute_min_wake_t();
    }

    /// Consumes any already-passed samples (`<= render_time`) into `(base_t, base_pos, base_hdg)`
    /// and pops the first strictly future sample (`> render_time`), if any.
    fn pop_next_future_sample(
        &mut self,
        slot_idx: usize,
        render_time: f64,
        base_t: &mut f64,
        base_pos: &mut [f32; 2],
        base_hdg: &mut f32,
    ) -> Option<PendingSample> {
        loop {
            let head = self.cold_slots[slot_idx].head;
            if head == NONE {
                return None;
            }
            let sample = self.sample_pool[head as usize];
            self.cold_slots[slot_idx].head = sample.next;
            if sample.next == NONE {
                self.cold_slots[slot_idx].tail = NONE;
            }
            self.free_samples.push(head);

            if sample.time <= render_time {
                *base_t = sample.time;
                *base_pos = sample.pos;
                *base_hdg = sample.heading;
                continue;
            }
            return Some(sample);
        }
    }

    fn build_segment(
        &self,
        base_t: f64,
        base_pos: [f32; 2],
        base_hdg: f32,
        target: PendingSample,
    ) -> Option<InterpSeg> {
        let dt = target.time - base_t;
        if !dt.is_finite() || dt < MIN_SEGMENT_DT_S {
            return None;
        }
        let dp = [target.pos[0] - base_pos[0], target.pos[1] - base_pos[1]];
        let dist_sq = dp[0] * dp[0] + dp[1] * dp[1];
        let dh = shortest_angle_delta_deg(base_hdg, target.heading);

        // Stationary: stay out of the hot loop.
        if dist_sq < MIN_MOVE_DIST_SQ_M && dh.abs() < MIN_TURN_DEG {
            return None;
        }

        // Implausible jump (teleport / respawn): snap instead of interpolating across the theater.
        let speed = (dist_sq as f64).sqrt() / dt;
        if !speed.is_finite() || speed > MAX_PLAUSIBLE_SPEED_MPS {
            return None;
        }

        Some(InterpSeg {
            p0: base_pos,
            dp,
            h0: base_hdg,
            dh,
            t0: (base_t - self.epoch_time) as f32,
            inv_dt: (1.0 / dt) as f32,
        })
    }

    fn deactivate_active(&mut self, idx: usize) {
        let last = self.active_segs.len() - 1;
        let removed_handle = self.active_handles[idx];
        let removed_slot = removed_handle.slot_index();
        if let Some(cold) = self.cold_slots.get_mut(removed_slot)
            && cold.active_idx == idx as u32
        {
            cold.active_idx = NONE;
        }

        self.active_segs.swap_remove(idx);
        self.active_rows.swap_remove(idx);
        self.active_handles.swap_remove(idx);
        self.active_wake_t.swap_remove(idx);

        if idx != last {
            let moved_handle = self.active_handles[idx];
            let moved_slot = moved_handle.slot_index();
            if let Some(cold) = self.cold_slots.get_mut(moved_slot)
                && cold.generation == moved_handle.generation()
            {
                cold.active_idx = idx as u32;
            }
        }
    }

    fn recompute_min_wake_t(&mut self) {
        let mut min_t = f32::INFINITY;
        for &t in &self.active_wake_t {
            if t < min_t {
                min_t = t;
            }
        }
        self.min_wake_t = min_t;
    }

    fn rebase_epoch(&mut self, new_epoch: f64) {
        let delta = if self.epoch_set {
            (new_epoch - self.epoch_time) as f32
        } else {
            0.0
        };
        self.epoch_time = new_epoch;
        self.epoch_set = true;
        if delta != 0.0 {
            for seg in &mut self.active_segs {
                seg.t0 -= delta;
            }
            for wt in &mut self.active_wake_t {
                if wt.is_finite() {
                    *wt -= delta;
                }
            }
            if self.min_wake_t.is_finite() {
                self.min_wake_t -= delta;
            }
        }
    }

    fn alloc_sample(&mut self, sample: PendingSample) -> u32 {
        if let Some(idx) = self.free_samples.pop() {
            self.sample_pool[idx as usize] = sample;
            idx
        } else {
            let idx = self.sample_pool.len() as u32;
            self.sample_pool.push(sample);
            idx
        }
    }

    fn free_chain(&mut self, mut idx: u32) {
        while idx != NONE {
            let next = self.sample_pool[idx as usize].next;
            self.free_samples.push(idx);
            idx = next;
        }
    }
}

#[inline]
fn normalize_deg(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    deg.rem_euclid(360.0)
}

#[inline]
fn shortest_angle_delta_deg(from: f32, to: f32) -> f32 {
    let mut d = (to - from).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d
}

#[cfg(test)]
mod tests {
    use orng_acmi::{ObjectId, parse_line};

    use super::*;

    fn owned(line: &str) -> OwnedRecord {
        parse_line(line).unwrap().unwrap().to_owned()
    }

    #[test]
    fn interpolates_position_and_wraps_heading_across_north() {
        let mut world = World::new();
        world.apply_owned(&owned("#0.0"));
        world.apply_owned(&owned(
            "a1,T=0|0|5000|0|0|0|1000|2000|350,Type=Air+FixedWing,CAS=200",
        ));
        world.apply_owned(&owned(
            "b1,T=0|0|0|0|0|0|5000|5000|0,Type=Ground+Static+Building",
        ));

        let mut smoother = MotionSmoother::new();
        smoother.reset(&mut world, 0.0);
        world.clear_dirty();

        // Lookahead sample at t = 1.0: jet moves +200m east, heading turns 350 -> 10 (+20 deg).
        let next = owned("a1,T=||||||1200|2000|10");
        smoother.ingest_lookahead(&world, 1.0, &next);

        smoother.evaluate(&mut world, 0.5, 0.5);
        assert_eq!(
            smoother.active_count(),
            1,
            "stationary building must not enter hot active_segs"
        );
        let row_a1 = world.entities().row_of(ObjectId(0xa1)).unwrap();
        let k = world.display_kinematics()[row_a1];
        assert!((k.pos[0] - 1100.0).abs() < 1e-3, "{:?}", k.pos);
        assert!((k.pos[1] - 2000.0).abs() < 1e-3, "{:?}", k.pos);
        // Midpoint between 350 and 10 is 0 (or 360).
        let hdg_err = shortest_angle_delta_deg(k.heading, 0.0).abs();
        assert!(hdg_err < 1e-3, "heading={}", k.heading);

        // Authoritative world kinematics remain completely untouched.
        assert_eq!(world.entities().kinematics()[row_a1].pos, [1000.0, 2000.0]);
    }

    #[test]
    fn capped_extrapolation_bridges_gap_and_converges_without_snap() {
        let mut world = World::new();
        world.apply_owned(&owned("#0.0"));
        world.apply_owned(&owned("a1,T=0|0|5000|0|0|0|0|0|90,Type=Air+FixedWing"));

        let mut smoother = MotionSmoother::new();
        smoother.reset(&mut world, 0.0);
        world.clear_dirty();

        smoother.ingest_lookahead(&world, 1.0, &owned("a1,T=||||||100|0|90"));

        // First evaluate inside [0.0..1.0] to arm the segment, then advance past t1=1.0.
        smoother.evaluate(&mut world, 0.5, 0.5);
        assert!((world.display_kinematics()[0].pos[0] - 50.0).abs() < 1e-3);

        // At t=1.25 (0.25s past t1=1.0), extrapolates smoothly to x=125.
        smoother.evaluate(&mut world, 1.25, 0.5);
        assert!((world.display_kinematics()[0].pos[0] - 125.0).abs() < 1e-3);

        // Late sample arrives for t=2.0 at x=220: should steer smoothly from 125 -> 220 with no snap.
        smoother.ingest_lookahead(&world, 2.0, &owned("a1,T=||||||220|0|90"));
        smoother.evaluate(&mut world, 1.25, 0.5);
        assert!((world.display_kinematics()[0].pos[0] - 125.0).abs() < 1e-2);
        smoother.evaluate(&mut world, 2.0, 0.5);
        assert!((world.display_kinematics()[0].pos[0] - 220.0).abs() < 1e-2);

        // Beyond max_extrap_s (0.5s), entity halts at cap and retires from hot loop.
        smoother.evaluate(&mut world, 3.0, 0.5);
        assert_eq!(smoother.active_count(), 0);
    }

    #[test]
    fn swap_remove_updates_active_row_without_corrupting_other_entities() {
        let mut world = World::new();
        world.apply_owned(&owned("#0.0"));
        world.apply_owned(&owned("a1,T=0|0|0|0|0|0|0|0|0,Type=Ground+Static"));
        world.apply_owned(&owned("b2,T=0|0|5000|0|0|0|1000|0|90,Type=Air+FixedWing"));

        let mut smoother = MotionSmoother::new();
        smoother.reset(&mut world, 0.0);
        world.clear_dirty();

        smoother.ingest_lookahead(&world, 1.0, &owned("b2,T=||||||1200|0|90"));
        smoother.evaluate(&mut world, 0.25, 0.5);
        assert!((world.display_kinematics()[1].pos[0] - 1050.0).abs() < 1e-2);

        // Remove a1 (row 0) -> b2 swaps from row 1 into row 0.
        world.apply_owned(&owned("#0.5"));
        world.apply_owned(&owned("-a1"));
        smoother.sync_world(&mut world, 0.5, std::iter::empty());
        world.clear_dirty();
        smoother.evaluate(&mut world, 0.5, 0.5);

        assert_eq!(world.entities().len(), 1);
        assert_eq!(world.entities().row_of(ObjectId(0xb2)), Some(0));
        assert!((world.display_kinematics()[0].pos[0] - 1100.0).abs() < 1e-2);
    }

    #[test]
    fn ignores_implausible_teleport_jumps() {
        let mut world = World::new();
        world.apply_owned(&owned("#0.0"));
        world.apply_owned(&owned("a1,T=0|0|5000|0|0|0|0|0|90,Type=Air+FixedWing"));

        let mut smoother = MotionSmoother::new();
        smoother.reset(&mut world, 0.0);
        world.clear_dirty();

        // 50 km jump in 0.1s (500,000 m/s) -> treated as teleport, not interpolated.
        smoother.ingest_lookahead(&world, 0.1, &owned("a1,T=||||||50000|0|90"));
        smoother.evaluate(&mut world, 0.05, 0.5);
        assert_eq!(smoother.active_count(), 0);
        assert_eq!(world.display_kinematics()[0].pos[0], 0.0);
    }
}
