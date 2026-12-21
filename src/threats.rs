//! Tactical threat grouping, Dynamic Threat Index scoring, mouseover threat callouts, and
//! global GCI threat warning alerts.

use std::collections::HashSet;

use glam::DVec2;
use orng_world::{ObjectId, World};

use crate::cluster::angular_diff_deg;
use crate::config::{Controller, Threats};
use crate::tactical::{
    self, Affiliation, Category, ContactOverrides, METERS_TO_FT, MPS_TO_KNOTS, NM_TO_METERS,
};

const GROUP_MAX_HDG_DEG: f64 = 30.0;
const GROUP_MAX_SPD_KT: f64 = 80.0;
/// Minimum true airspeed (kt) for a fixed-wing aircraft to be considered airborne (filters out
/// cold-start/parked jets on any airfield regardless of MSL elevation).
const MIN_AIRBORNE_FIXED_WING_TAS_KT: f64 = 45.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThreatTier {
    Low,
    Medium,
    High,
    Critical,
}

impl ThreatTier {
    pub fn from_score(score: u8) -> Self {
        if score >= 80 {
            Self::Critical
        } else if score >= 55 {
            Self::High
        } else if score >= 30 {
            Self::Medium
        } else {
            Self::Low
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "CRIT",
            Self::High => "HIGH",
            Self::Medium => "MED",
            Self::Low => "LOW",
        }
    }
}

/// World-space kinematic group of hostile fixed-wing aircraft (independent of screen zoom).
#[derive(Clone, Debug)]
pub struct HostileGroup {
    pub pos: [f32; 2],
    pub min_alt_m: f32,
    pub max_alt_m: f32,
    pub heading_deg: f64,
    pub tas_kt: f64,
    pub mach: f32,
    pub count: usize,
    pub type_label: String,
    pub locked_targets: HashSet<ObjectId>,
}

/// One ranked threat group relative to a hovered contact or alerted friendly flight.
#[derive(Clone, Debug)]
pub struct ThreatCallout {
    pub rank: usize,
    pub score: u8,
    pub tier: ThreatTier,
    pub locked_on_ref: bool,
    pub group_pos: [f32; 2],
    pub count: usize,
    pub type_label: String,
    pub alt_str: String,
    /// Relative heading of bandit w.r.t. line-of-sight from ref to bandit (`180°` = pure HOT ↓,
    /// `90°` = beaming right →, `270°` = beaming left ←, `0°` = pure DRG ↑).
    pub aspect_rel_deg: f32,
    pub aspect_brevity: &'static str,
    /// `(bearing_deg, range_nm)` from reference contact to threat group (magnetic-adjusted).
    pub braa: (f64, f64),
    /// `(bearing_deg, range_nm)` from theater bullseye to threat group, if bullseye exists.
    pub bullseye: Option<(f64, f64)>,
}

/// One active threat warning for an overworked GCI controller.
#[derive(Clone, Debug)]
pub struct GciAlert {
    pub friendly_label: String,
    pub friendly_pos: [f32; 2],
    pub friendly_ids: Vec<ObjectId>,
    pub threat: ThreatCallout,
    pub offscreen: bool,
}

/// Active GCI alert list along with the uncapped total count of alerted friendly flights.
#[derive(Clone, Debug, Default)]
pub struct GciAlertSummary {
    pub alerts: Vec<GciAlert>,
    pub total_count: usize,
}

/// Estimates true airspeed (knots) from ACMI telemetry (`TAS`, `Mach` + ISA temperature, or
/// density-altitude-corrected `CAS`). Using TAS rather than CAS avoids severely understating
/// closing speeds at high altitude (e.g. FL270 Mach 0.77 is ~460 kt TAS vs ~310 kt CAS).
pub fn estimate_tas_kt(cas_mps: f32, alt_m: f32, tas_mps: f32, mach: f32) -> f64 {
    if tas_mps > 5.0 {
        return tas_mps as f64 * MPS_TO_KNOTS;
    }
    let h_m = (alt_m as f64).clamp(0.0, 20_000.0);
    let cas_kt = if cas_mps > 0.0 {
        cas_mps as f64 * MPS_TO_KNOTS
    } else {
        0.0
    };
    let tas_from_mach = if mach > 0.05 {
        let temp_k = (288.15 - 0.0065 * h_m).max(216.65);
        let speed_of_sound_kt = 38.967_854 * temp_k.sqrt();
        mach as f64 * speed_of_sound_kt
    } else {
        0.0
    };
    // Prefer Mach-derived TAS when Mach is plausible (handles compressibility cleanly),
    // falling back to density-altitude-corrected CAS if Mach is missing or glitched (e.g. 0.06).
    if tas_from_mach >= cas_kt * 0.9 && tas_from_mach > 5.0 {
        return tas_from_mach;
    }
    if cas_kt > 5.0 {
        let sigma = if h_m <= 11_000.0 {
            (1.0 - 0.0065 * h_m / 288.15).powf(4.255_88)
        } else {
            0.297_076 * (-(h_m - 11_000.0) / 6_341.62).exp()
        };
        return cas_kt / sigma.sqrt().max(0.25);
    }
    tas_from_mach
}

/// Groups all alive airborne hostile fixed-wing aircraft in world space into tactical flights.
pub fn collect_hostile_fixed_wing(
    world: &World,
    group_radius_nm: f64,
    controller: &Controller,
    overrides: &ContactOverrides,
) -> Vec<HostileGroup> {
    let entities = world.entities();
    let ids = entities.ids();
    let kinematics = world.display_kinematics();
    let visuals = entities.visual();
    let flights = entities.flight();
    let metas = entities.meta();
    let locks = entities.locks();

    struct Cand {
        row: usize,
        id: ObjectId,
        pos: DVec2,
        heading_deg: f64,
        tas_kt: f64,
        alt_m: f32,
        mach: f32,
    }

    let mut cands = Vec::new();
    for row in 0..entities.len() {
        let vis = visuals[row];
        if tactical::classify_kind(vis.kind) != Category::FixedWing {
            continue;
        }
        let aff = tactical::resolve_affiliation(world, ids[row], vis, controller, overrides);
        if aff != Affiliation::Hostile {
            continue;
        }
        let meta = metas[row];
        if is_non_combat_aircraft(world.str(meta.name), world.str(meta.type_tags)) {
            continue;
        }
        let kin = kinematics[row];
        let fl = flights[row];
        let tas_kt = estimate_tas_kt(kin.cas, kin.alt, fl.tas, fl.mach);
        if tas_kt < MIN_AIRBORNE_FIXED_WING_TAS_KT {
            continue;
        }
        cands.push(Cand {
            row,
            id: ids[row],
            pos: DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64),
            heading_deg: (kin.heading as f64).rem_euclid(360.0),
            tas_kt,
            alt_m: kin.alt,
            mach: fl.mach,
        });
    }

    cands.sort_by_key(|c| c.id.0);
    let radius_m = group_radius_nm.max(0.5) * NM_TO_METERS;
    let mut used = vec![false; cands.len()];
    let mut groups = Vec::new();

    for i in 0..cands.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut members = vec![i];
        let mut sum_pos = cands[i].pos;

        for j in (i + 1)..cands.len() {
            if used[j] {
                continue;
            }
            let seed = &cands[i];
            let cand = &cands[j];
            let centroid = sum_pos / members.len() as f64;
            if seed.pos.distance(cand.pos) <= radius_m
                && centroid.distance(cand.pos) <= radius_m
                && angular_diff_deg(seed.heading_deg, cand.heading_deg) <= GROUP_MAX_HDG_DEG
                && (seed.tas_kt - cand.tas_kt).abs() <= GROUP_MAX_SPD_KT
            {
                used[j] = true;
                sum_pos += cand.pos;
                members.push(j);
            }
        }

        let n = members.len() as f64;
        let centroid = sum_pos / n;
        let mut sin_sum = 0.0_f64;
        let mut cos_sum = 0.0_f64;
        let mut tas_sum = 0.0_f64;
        let mut mach_sum = 0.0_f32;
        let mut min_alt = f32::INFINITY;
        let mut max_alt = f32::NEG_INFINITY;
        let mut locked_targets = HashSet::new();

        for &m in &members {
            let c = &cands[m];
            let (s, cs) = c.heading_deg.to_radians().sin_cos();
            sin_sum += s;
            cos_sum += cs;
            tas_sum += c.tas_kt;
            mach_sum += c.mach;
            min_alt = min_alt.min(c.alt_m);
            max_alt = max_alt.max(c.alt_m);
            for target in locks[c.row].iter().copied().filter(|t| t.0 != 0) {
                locked_targets.insert(target);
            }
        }

        let heading_deg = sin_sum.atan2(cos_sum).to_degrees().rem_euclid(360.0);
        let type_label = group_aircraft_type(world, metas, &members.iter().map(|&m| cands[m].row).collect::<Vec<_>>());
        groups.push(HostileGroup {
            pos: [centroid.x as f32, centroid.y as f32],
            min_alt_m: min_alt,
            max_alt_m: max_alt,
            heading_deg,
            tas_kt: tas_sum / n,
            mach: mach_sum / members.len() as f32,
            count: members.len(),
            type_label,
            locked_targets,
        });
    }

    groups
}

/// Reference contact or flight kinematics against which hostile threats are ranked.
pub struct ThreatReference<'a> {
    pub pos: DVec2,
    pub vel_kt: DVec2,
    pub alt_m: f32,
    pub ids: &'a [ObjectId],
}

/// Shared scene inputs for evaluating hostile threats relative to a reference contact or flight.
pub struct ThreatContext<'a> {
    pub hostiles: &'a [HostileGroup],
    pub bullseye_world: Option<DVec2>,
    pub mag_var_deg: f64,
    pub cfg: &'a Threats,
}

/// Shared per-frame inputs for evaluating global GCI threat warnings across friendly flights.
pub struct GciAlertContext<'a> {
    pub world: &'a World,
    pub hostiles: &'a [HostileGroup],
    pub bullseye_world: Option<DVec2>,
    pub mag_var_deg: f64,
    pub cfg: &'a Threats,
    pub controller: &'a Controller,
    pub overrides: &'a ContactOverrides,
}

/// Engagement geometry and strength inputs for [`compute_threat_score`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct ThreatScoreInputs {
    pub range_nm: f64,
    pub bandit_vc_kt: f64,
    pub mutual_vc_kt: f64,
    pub nose_off_deg: f64,
    pub bandit_alt_m: f32,
    pub ref_alt_m: f32,
    pub bandit_mach: f32,
    pub count: usize,
    pub locked_on_ref: bool,
}

/// Evaluates and ranks the top hostile fixed-wing threat groups relative to a reference point
/// and velocity (a hovered friendly/neutral/unknown contact or group).
pub fn evaluate_threats(
    reference: &ThreatReference<'_>,
    ctx: &ThreatContext<'_>,
) -> Vec<ThreatCallout> {
    let ThreatReference {
        pos: ref_pos,
        vel_kt: ref_vel_kt,
        alt_m: ref_alt_m,
        ids: ref_ids,
    } = *reference;
    let ThreatContext {
        hostiles,
        bullseye_world,
        mag_var_deg,
        cfg,
    } = *ctx;
    let mut ranked: Vec<ThreatCallout> = hostiles
        .iter()
        .filter_map(|group| {
            let g_pos = DVec2::new(group.pos[0] as f64, group.pos[1] as f64);
            let range_nm = tactical::world_distance_nm(ref_pos, g_pos);
            if range_nm > cfg.max_range_nm {
                return None;
            }
            let locked_on_ref = ref_ids.iter().any(|id| group.locked_targets.contains(id));

            // Line-of-sight bearing from ref to bandit (true degrees, clockwise from north).
            let delta = g_pos - ref_pos;
            let los_true_deg = if delta.length_squared() > 1.0 {
                delta.x.atan2(delta.y).to_degrees().rem_euclid(360.0)
            } else {
                0.0
            };
            let braa_brg = tactical::apply_mag_var(los_true_deg, mag_var_deg);

            // Relative heading of bandit w.r.t. LOS from ref: 180° = pure HOT (↓), 0° = pure DRG (↑).
            let aspect_rel_deg = (group.heading_deg - los_true_deg).rem_euclid(360.0);
            let nose_off_deg = angular_diff_deg(aspect_rel_deg, 180.0);
            let aspect_brevity = aspect_label(nose_off_deg);

            // Closing velocity along LOS in true airspeed knots (positive = closing toward ref).
            let (bs, bc) = group.heading_deg.to_radians().sin_cos();
            let bandit_vel_kt = DVec2::new(bs, bc) * group.tas_kt;
            let los_unit = if delta.length_squared() > 1.0 {
                delta.normalize()
            } else {
                DVec2::Y
            };
            let bandit_vc_kt = -bandit_vel_kt.dot(los_unit);
            let mutual_vc_kt = (ref_vel_kt - bandit_vel_kt).dot(los_unit);

            let score = compute_threat_score(&ThreatScoreInputs {
                range_nm,
                bandit_vc_kt,
                mutual_vc_kt,
                nose_off_deg,
                bandit_alt_m: group.max_alt_m,
                ref_alt_m,
                bandit_mach: group.mach,
                count: group.count,
                locked_on_ref,
            });

            let bullseye = bullseye_world.map(|be| {
                (
                    tactical::world_bearing_deg(be, g_pos, mag_var_deg),
                    tactical::world_distance_nm(be, g_pos),
                )
            });

            Some(ThreatCallout {
                rank: 0,
                score,
                tier: ThreatTier::from_score(score),
                locked_on_ref,
                group_pos: group.pos,
                count: group.count,
                type_label: group.type_label.clone(),
                alt_str: format_alt_stack(group.min_alt_m, group.max_alt_m),
                aspect_rel_deg: aspect_rel_deg as f32,
                aspect_brevity,
                braa: (braa_brg, range_nm),
                bullseye,
            })
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.braa.1.total_cmp(&b.braa.1))
    });
    ranked.truncate(cfg.max_groups as usize);
    for (idx, item) in ranked.iter_mut().enumerate() {
        item.rank = idx + 1;
    }
    ranked
}

/// Evaluates global GCI threat warnings across all friendly airborne flights, returning the
/// highest-priority alerts exceeding `ctx.cfg.alert_threshold` (or actively locked).
pub fn evaluate_gci_alerts(
    ctx: &GciAlertContext<'_>,
    is_onscreen: impl Fn([f32; 2]) -> bool,
) -> GciAlertSummary {
    let GciAlertContext {
        world,
        hostiles,
        bullseye_world,
        mag_var_deg,
        cfg,
        controller,
        overrides,
    } = *ctx;
    if !cfg.alerts_enabled || hostiles.is_empty() {
        return GciAlertSummary::default();
    }

    let entities = world.entities();
    let ids = entities.ids();
    let kinematics = world.display_kinematics();
    let visuals = entities.visual();
    let flights = entities.flight();
    let metas = entities.meta();

    struct FriendlyCand {
        row: usize,
        id: ObjectId,
        pos: DVec2,
        vel_kt: DVec2,
        heading_deg: f64,
        tas_kt: f64,
        alt_m: f32,
    }

    let mut friendlies = Vec::new();
    for row in 0..entities.len() {
        let vis = visuals[row];
        let cat = tactical::classify_kind(vis.kind);
        if !matches!(cat, Category::FixedWing | Category::RotaryWing) {
            continue;
        }
        let aff = tactical::resolve_affiliation(world, ids[row], vis, controller, overrides);
        if aff != Affiliation::Friendly {
            continue;
        }
        let kin = kinematics[row];
        let fl = flights[row];
        let tas_kt = estimate_tas_kt(kin.cas, kin.alt, fl.tas, fl.mach);
        // Skip cold-start / parked aircraft regardless of airfield MSL elevation.
        if cat == Category::FixedWing && tas_kt < MIN_AIRBORNE_FIXED_WING_TAS_KT {
            continue;
        }
        if cat == Category::RotaryWing && tas_kt < 10.0 && kin.alt < 20.0 {
            continue;
        }
        let heading_deg = (kin.heading as f64).rem_euclid(360.0);
        let (s, c) = heading_deg.to_radians().sin_cos();
        friendlies.push(FriendlyCand {
            row,
            id: ids[row],
            pos: DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64),
            vel_kt: DVec2::new(s, c) * tas_kt,
            heading_deg,
            tas_kt,
            alt_m: kin.alt,
        });
    }

    // Group friendly wingmen into world-space flights so a 4-ship produces one alert instead of four.
    friendlies.sort_by_key(|f| f.id.0);
    let radius_m = cfg.group_radius_nm.max(0.5) * NM_TO_METERS;
    let mut used = vec![false; friendlies.len()];
    let mut alerts = Vec::new();

    let single_cfg = Threats {
        max_groups: 1,
        ..*cfg
    };

    for i in 0..friendlies.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut members = vec![i];
        let mut sum_pos = friendlies[i].pos;
        for j in (i + 1)..friendlies.len() {
            if used[j] {
                continue;
            }
            let centroid = sum_pos / members.len() as f64;
            if friendlies[i].pos.distance(friendlies[j].pos) <= radius_m
                && centroid.distance(friendlies[j].pos) <= radius_m
                && angular_diff_deg(friendlies[i].heading_deg, friendlies[j].heading_deg)
                    <= GROUP_MAX_HDG_DEG
                && (friendlies[i].tas_kt - friendlies[j].tas_kt).abs() <= GROUP_MAX_SPD_KT
            {
                used[j] = true;
                sum_pos += friendlies[j].pos;
                members.push(j);
            }
        }

        let n = members.len() as f64;
        let centroid = sum_pos / n;
        let member_ids: Vec<ObjectId> = members.iter().map(|&m| friendlies[m].id).collect();

        // Evaluate the worst-case (highest-threat) member in the flight so a lead/trailer closer
        // to bandits doesn't have its threat diluted by averaging with wingmen.
        let mut worst_threat: Option<ThreatCallout> = None;
        let threat_ctx = ThreatContext {
            hostiles,
            bullseye_world,
            mag_var_deg,
            cfg: &single_cfg,
        };
        for &m in &members {
            let f = &friendlies[m];
            let top = evaluate_threats(
                &ThreatReference {
                    pos: f.pos,
                    vel_kt: f.vel_kt,
                    alt_m: f.alt_m,
                    ids: &member_ids,
                },
                &threat_ctx,
            );
            if let Some(cand) = top.into_iter().next() {
                let better = worst_threat.as_ref().is_none_or(|cur| {
                    cand.score > cur.score
                        || (cand.score == cur.score && cand.braa.1 < cur.braa.1)
                });
                if better {
                    worst_threat = Some(cand);
                }
            }
        }
        let Some(threat) = worst_threat else {
            continue;
        };
        let close_lock = threat.locked_on_ref && threat.braa.1 <= 45.0;
        if (threat.score as u32) < cfg.alert_threshold && !close_lock {
            continue;
        }

        let friendly_pos = [centroid.x as f32, centroid.y as f32];
        let member_rows: Vec<usize> = members.iter().map(|&m| friendlies[m].row).collect();
        let friendly_label =
            format_friendly_group_label(world, metas, &member_rows, &member_ids, overrides);

        alerts.push(GciAlert {
            friendly_label,
            friendly_pos,
            friendly_ids: member_ids,
            offscreen: !is_onscreen(friendly_pos),
            threat,
        });
    }

    // Rank strictly by Dynamic Threat Index (which already incorporates active radar lock bonus),
    // so a distant 60 NM lock cannot crowd out an unlocked MiG-29 hot inside 22 NM.
    alerts.sort_by(|a, b| {
        b.threat
            .score
            .cmp(&a.threat.score)
            .then_with(|| b.threat.locked_on_ref.cmp(&a.threat.locked_on_ref))
            .then_with(|| a.threat.braa.1.total_cmp(&b.threat.braa.1))
    });
    let total_count = alerts.len();
    alerts.truncate(cfg.max_alerts as usize);
    GciAlertSummary {
        alerts,
        total_count,
    }
}

/// Dynamic Threat Index (`0..=100`):
/// - Steep close-range proximity floor inside ~15 NM (slow bandit at 10 NM is still CRIT).
/// - BVR closing-speed / Time-to-Intercept & aspect curve calibrated for real TAS closure
///   (e.g. MiG-29S 22 NM HOT is CRIT even without lock; fast hot at 50 NM >> slow cold at 30 NM).
/// - Energy/altitude WEZ advantage, multi-ship strength multiplier, and active radar lock bonus.
pub(crate) fn compute_threat_score(inputs: &ThreatScoreInputs) -> u8 {
    let ThreatScoreInputs {
        range_nm,
        bandit_vc_kt,
        mutual_vc_kt,
        nose_off_deg,
        bandit_alt_m,
        ref_alt_m,
        bandit_mach,
        count,
        locked_on_ref,
    } = *inputs;
    // 1. Proximity floor: high danger inside ~15 NM regardless of aspect/speed, and strong
    //    BVR weapon engagement pressure inside 25 NM.
    let proximity = if range_nm <= 12.0 {
        80.0 + (12.0 - range_nm) * 1.4
    } else if range_nm <= 25.0 {
        46.0 + (25.0 - range_nm) / 13.0 * 34.0
    } else if range_nm <= 60.0 {
        14.0 + (60.0 - range_nm) / 35.0 * 32.0
    } else {
        (14.0 * (1.0 - (range_nm - 60.0) / 80.0)).max(0.0)
    };

    // Outside immediate proximity (< 14 NM), a cold/fleeing bandit is dramatically less threatening.
    let aspect_weight = if range_nm <= 14.0 {
        1.0
    } else {
        // 1.0 when HOT (0° off nose), ~0.64 beaming (90°), ~0.28 dragging (180°).
        let cos_a = nose_off_deg.to_radians().cos();
        let raw = 0.64 + 0.36 * cos_a;
        let blend = ((range_nm - 14.0) / 8.0).clamp(0.0, 1.0);
        1.0 + (raw - 1.0) * blend
    };
    let base_range = proximity * aspect_weight;

    // 2. Closing / Time-to-Intercept threat for hot/flanking contacts (in TAS knots).
    let effective_vc = (bandit_vc_kt.max(0.0) * 0.55 + mutual_vc_kt.max(0.0) * 0.45)
        .max(bandit_vc_kt.max(0.0) * 0.85);
    let closing_score = if effective_vc > 40.0 && nose_off_deg < 105.0 {
        let tti_min = range_nm / (effective_vc / 60.0);
        let hot_factor = ((105.0 - nose_off_deg) / 105.0).clamp(0.0, 1.0);
        96.0 * (-tti_min / 6.5).exp() * (0.40 + 0.60 * hot_factor)
    } else {
        0.0
    };

    // Take the stronger of range-proximity vs closing-TTI, plus a synergy bonus when both are high.
    let mut score = base_range.max(closing_score) + 0.32 * base_range.min(closing_score);

    // 3. Energy / altitude WEZ advantage (only when pointed generally toward ref).
    let hot_align = nose_off_deg.to_radians().cos().max(0.0);
    let alt_adv_ft = ((bandit_alt_m - ref_alt_m) as f64 * METERS_TO_FT).clamp(0.0, 25_000.0);
    let alt_bonus = (alt_adv_ft / 25_000.0) * 8.0 * hot_align;
    let speed_bonus = ((bandit_mach as f64 - 0.75).clamp(0.0, 1.25) / 1.25) * 9.0 * hot_align;
    score += alt_bonus + speed_bonus;

    // 4. Multi-ship strength multiplier.
    let strength_mult = 1.0 + 0.08 * (count.saturating_sub(1).min(4)) as f64;
    score *= strength_mult;

    // 5. Active radar lock bonus, gated by plausible BVR missile engagement range & nose aspect.
    //    Prevents long-range surveillance/RWS locks (70-120 NM) from spoofing critical threats.
    if locked_on_ref && nose_off_deg <= 80.0 {
        if range_nm <= 45.0 {
            score = (score + 22.0).max(78.0);
        } else if range_nm <= 70.0 {
            let t = (70.0 - range_nm) / 25.0;
            score += 18.0 * t;
        }
    }

    score.round().clamp(0.0, 100.0) as u8
}

/// Identifies unarmed/support fixed-wing aircraft (AWACS, tankers, transports, recon heavies)
/// that should not be treated as lethal air-to-air shooters (notably Falcon BMS's A-50 Mainstay,
/// which emits `LockedTarget` at 100+ NM with its surveillance radar).
pub(crate) fn is_non_combat_aircraft(name: &str, type_tags: &str) -> bool {
    for tag in type_tags.split('+') {
        let t = tag.trim();
        if t.eq_ignore_ascii_case("tanker")
            || t.eq_ignore_ascii_case("transport")
            || t.eq_ignore_ascii_case("awacs")
            || t.eq_ignore_ascii_case("support")
        {
            return true;
        }
    }

    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }

    const SUPPORT_PREFIXES: &[&str] = &[
        // AWACS / AEW&C / Surveillance
        "a-50", "a50", "e-2", "e-3", "e-7", "e-8", "e-767", "kj-200", "kj-500", "kj-2000",
        "ec-130", "ec-135", "rc-135", "wc-135", "ep-3", "mainstay", "sentry", "hawkeye", "awacs",
        // Tankers
        "kc-10", "kc-46", "kc-130", "kc-135", "il-78",
        // Transports / Utility / Airliners
        "il-76", "an-2", "an-12", "an-24", "an-26", "an-30", "an-32", "an-72", "an-124", "an-225",
        "c-2", "c-5", "c-17", "c-27", "c-40", "c-130", "c-141", "c-160", "y-8", "y-9", "y-20",
        "tu-134", "tu-154", "yak-40", "b-707", "a330", "dc-10",
    ];

    SUPPORT_PREFIXES.iter().any(|prefix| {
        let Some(rest) = lower.strip_prefix(prefix) else {
            return false;
        };
        // If the prefix ends with a digit (e.g. "an-2", "a-50"), ensure the next character isn't
        // another digit so "an-2" matches "An-2" / "An-2M" but never an unrelated number.
        let ends_digit = prefix.as_bytes().last().is_some_and(u8::is_ascii_digit);
        match rest.as_bytes().first() {
            None => true,
            Some(&b) if ends_digit => !b.is_ascii_digit(),
            Some(&b) => !b.is_ascii_alphanumeric(),
        }
    })
}

fn aspect_label(nose_off_deg: f64) -> &'static str {
    if nose_off_deg <= 32.0 {
        "HOT"
    } else if nose_off_deg <= 70.0 {
        "FLK"
    } else if nose_off_deg <= 112.0 {
        "BM"
    } else {
        "DRG"
    }
}

/// Formats threat altitude in ALSSA brevity thousands of feet (e.g. `24k`, `0.5k`, `28-22k`).
fn format_alt_stack(min_alt_m: f32, max_alt_m: f32) -> String {
    let min_ft = (min_alt_m as f64 * METERS_TO_FT).max(0.0);
    let max_ft = (max_alt_m as f64 * METERS_TO_FT).max(0.0);
    let min_k = (min_ft / 1000.0).round() as u64;
    let max_k = (max_ft / 1000.0).round() as u64;
    if max_k.saturating_sub(min_k) > 1 {
        return format!("{max_k}-{min_k}k");
    }
    let avg_ft = (min_ft + max_ft) * 0.5;
    if avg_ft < 950.0 {
        format!("{:.1}k", (avg_ft / 1000.0).max(0.1))
    } else {
        format!("{}k", (avg_ft / 1000.0).round() as u64)
    }
}

fn group_aircraft_type(world: &World, metas: &[orng_world::Meta], rows: &[usize]) -> String {
    let first = world.str(metas[rows[0]].name);
    if !first.is_empty() && rows.iter().all(|&r| world.str(metas[r].name) == first) {
        return first.to_owned();
    }
    if !first.is_empty() {
        format!("{first}+")
    } else {
        "Bandit".to_owned()
    }
}

/// Formats a friendly flight's alert label: full display name for a single-ship, or a
/// comma-separated list of member callsigns/pilots for multi-ship flights (falling back to
/// `N× <Type>` only when none of the aircraft have a callsign or pilot and all share one type).
fn format_friendly_group_label(
    world: &World,
    metas: &[orng_world::Meta],
    rows: &[usize],
    ids: &[ObjectId],
    overrides: &ContactOverrides,
) -> String {
    if rows.len() == 1 {
        let name = tactical::display_name_with(world, ids[0], &metas[rows[0]], overrides);
        return if name.is_empty() {
            format!("{}", ids[0])
        } else {
            name
        };
    }

    const MAX_LISTED: usize = 4;
    let mut has_individual_id = false;
    let mut names = Vec::with_capacity(rows.len());
    for (&row, &id) in rows.iter().zip(ids.iter()) {
        let meta = &metas[row];
        let custom = overrides.get(id).and_then(|ov| ov.callsign.as_deref());
        let callsign = world.str(meta.callsign).trim();
        let pilot = world.str(meta.pilot).trim();
        let ac_name = world.str(meta.name).trim();
        let label = if let Some(custom) = custom {
            has_individual_id = true;
            custom.to_owned()
        } else if !callsign.is_empty() {
            has_individual_id = true;
            callsign.to_owned()
        } else if !pilot.is_empty() {
            has_individual_id = true;
            pilot.to_owned()
        } else if !ac_name.is_empty() {
            ac_name.to_owned()
        } else {
            format!("{id}")
        };
        names.push(label);
    }

    // If all members lack callsign/pilot and share the same airframe type (e.g. two AI F-16CM-50s),
    // show "2× F-16CM-50" instead of repeating the airframe name verbatim.
    if !has_individual_id && names.iter().all(|n| n == &names[0]) {
        return format!("{}\u{00d7} {}", names.len(), names[0]);
    }

    let overflow = names.len().saturating_sub(MAX_LISTED);
    let shown = &names[..names.len().min(MAX_LISTED)];
    if overflow > 0 {
        format!("{}, +{overflow}", shown.join(", "))
    } else {
        shown.join(", ")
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
            }
        }
    }

    #[test]
    fn fast_hot_at_50nm_outranks_slow_cold_at_30nm_while_slow_at_10nm_is_critical() {
        // Fast Mach 1.15 (~650 kt) hot closing bandit at 50 NM.
        let fast_hot_50 = compute_threat_score(&ThreatScoreInputs {
            range_nm: 50.0,
            bandit_vc_kt: 650.0,
            mutual_vc_kt: 650.0,
            nose_off_deg: 0.0,
            bandit_alt_m: 9000.0,
            ref_alt_m: 7600.0,
            bandit_mach: 1.15,
            count: 2,
            locked_on_ref: false,
        });
        // Slow 250 kt fleeing/cold bandit at 30 NM.
        let slow_cold_30 = compute_threat_score(&ThreatScoreInputs {
            range_nm: 30.0,
            bandit_vc_kt: -250.0,
            mutual_vc_kt: -250.0,
            nose_off_deg: 180.0,
            bandit_alt_m: 5000.0,
            ref_alt_m: 7600.0,
            bandit_mach: 0.45,
            count: 2,
            locked_on_ref: false,
        });
        // Slow 220 kt bandit at 10 NM even when dragging/cold!
        let slow_cold_10 = compute_threat_score(&ThreatScoreInputs {
            range_nm: 10.0,
            bandit_vc_kt: -220.0,
            mutual_vc_kt: -220.0,
            nose_off_deg: 180.0,
            bandit_alt_m: 5000.0,
            ref_alt_m: 7600.0,
            bandit_mach: 0.40,
            count: 1,
            locked_on_ref: false,
        });

        assert!(
            fast_hot_50 > slow_cold_30 + 20,
            "expected fast hot @ 50 NM ({fast_hot_50}) >> slow cold @ 30 NM ({slow_cold_30})"
        );
        assert!(
            slow_cold_10 >= 75,
            "expected slow bandit @ 10 NM ({slow_cold_10}) to be HIGH/CRIT regardless of aspect"
        );
    }

    #[test]
    fn threat_grouping_and_360_aspect_and_locks() {
        let mut world = World::new();
        // Friendly at (500km, 500km).
        // Group A: 2x MiG-29 40 NM directly North, flying South (180° = pure HOT) and locking friendly.
        // Group B: 1x Su-25 30 NM directly East, flying East (90° = pure DRG).
        // Missile & Rotorcraft should be ignored (hostile fixed-wing only).
        let n40 = 500_000.0 + 40.0 * NM_TO_METERS;
        let e30 = 500_000.0 + 30.0 * NM_TO_METERS;
        feed(
            &mut world,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,CallSign=Viper11,Name=F-16C,Coalition=U.S.,CAS=220,Mach=0.85\n\
                 2,T=0|0|9144|0|0|0|500000|{n40}|180,Type=Air+FixedWing,Name=MiG-29,Coalition=DPRK,Color=Red,CAS=320,Mach=1.10,LockedTarget=1\n\
                 3,T=0|0|9200|0|0|0|501000|{n40}|182,Type=Air+FixedWing,Name=MiG-29,Coalition=DPRK,Color=Red,CAS=318,Mach=1.08\n\
                 4,T=0|0|4000|0|0|0|{e30}|500000|90,Type=Air+FixedWing,Name=Su-25,Coalition=DPRK,Color=Red,CAS=150,Mach=0.50\n\
                 5,T=0|0|500|0|0|0|502000|502000|180,Type=Air+Rotorcraft,Name=Mi-24,Coalition=DPRK,Color=Red,CAS=60\n\
                 6,T=0|0|7620|0|0|0|503000|503000|180,Type=Weapon+Missile,Name=R-77,Coalition=DPRK,Color=Red,CAS=600\n"
            ),
        );

        let cfg = Threats::default();
        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let hostiles = collect_hostile_fixed_wing(&world, cfg.group_radius_nm, &ctrl, &ov);
        assert_eq!(hostiles.len(), 2, "only hostile fixed-wing groups should be collected");

        let threats = evaluate_threats(
            &ThreatReference {
                pos: DVec2::new(500_000.0, 500_000.0),
                vel_kt: DVec2::new(0.0, 220.0 * MPS_TO_KNOTS),
                alt_m: 7620.0,
                ids: &[ObjectId(1)],
            },
            &ThreatContext {
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
            },
        );
        assert_eq!(threats.len(), 2);
        // Rank 1: locked hot 2x MiG-29 pair.
        assert_eq!(threats[0].count, 2);
        assert_eq!(threats[0].type_label, "MiG-29");
        assert!(threats[0].locked_on_ref);
        assert_eq!(threats[0].aspect_brevity, "HOT");
        assert!((threats[0].aspect_rel_deg - 180.0).abs() < 3.0);
        assert_eq!(threats[0].tier, ThreatTier::Critical);

        // Rank 2: cold Su-25 dragging East.
        assert_eq!(threats[1].type_label, "Su-25");
        assert_eq!(threats[1].aspect_brevity, "DRG");
        assert!(threats[1].aspect_rel_deg < 3.0 || threats[1].aspect_rel_deg > 357.0);

        // Global GCI alerts should catch Viper11!
        let summary = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world,
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| false,
        );
        assert_eq!(summary.alerts.len(), 1);
        assert_eq!(summary.total_count, 1);
        assert_eq!(summary.alerts[0].friendly_label, "Viper11");
        assert!(summary.alerts[0].offscreen);
        assert!(summary.alerts[0].threat.locked_on_ref);
    }

    #[test]
    fn mig29_22nm_hot_triggers_critical_alert_and_outranks_distant_lock() {
        let mut world = World::new();
        // Realistic BMS telemetry: MiG-29S at FL265 (8077m), CAS=160 m/s (~311 kt CAS, ~461 kt TAS), Mach=0.77,
        // 22 NM directly North of Viper11, pure HOT, NO radar lock yet!
        // Also add a 42 NM locked MiG-29 on Eagle11 (which triggers an alert at ~78), and a parked An-24 at 85m MSL.
        let n22 = 500_000.0 + 22.0 * NM_TO_METERS;
        let e200 = 500_000.0 + 200.0 * NM_TO_METERS;
        let n42 = 500_000.0 + 42.0 * NM_TO_METERS;
        feed(
            &mut world,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,CallSign=Viper11,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 2,T=0|0|8077|0|0|0|500000|{n22}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77\n\
                 3,T=0|0|8077|0|0|0|500500|{n22}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77\n\
                 4,T=0|0|7620|0|0|0|{e200}|500000|90,Type=Air+FixedWing,CallSign=Eagle11,Name=F-15C,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 5,T=0|0|8077|0|0|0|{e200}|{n42}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=150,Mach=0.75,LockedTarget=4\n\
                 6,T=0|0|85.46|0|0|0|501000|501000|45,Type=Air+FixedWing,Name=An-24,Coalition=DPRK,Color=Red,CAS=0,Mach=0\n"
            ),
        );

        let cfg = Threats {
            max_alerts: 1,
            ..Threats::default()
        };
        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let hostiles = collect_hostile_fixed_wing(&world, cfg.group_radius_nm, &ctrl, &ov);
        // Parked An-24 at 85m MSL must be excluded!
        assert_eq!(hostiles.len(), 2);

        let summary = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world,
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        assert_eq!(summary.total_count, 2);
        assert_eq!(summary.alerts.len(), 1);
        // Viper11 with 2x MiG-29S 22 NM HOT (unlocked!) MUST outrank Eagle11's distant 60 NM lock.
        assert_eq!(summary.alerts[0].friendly_label, "Viper11");
        assert_eq!(summary.alerts[0].threat.tier, ThreatTier::Critical);
        assert!(
            summary.alerts[0].threat.score >= 85,
            "2x MiG-29S 22 NM HOT should score CRIT (>= 85), got {}",
            summary.alerts[0].threat.score
        );

        // Even if Viper11 is flying cold (heading 180°), 2x MiG-29S 22 NM HOT must still trigger an alert!
        feed(
            &mut world,
            "#2\n1,T=0|0|7620|0|0|0|500000|500000|180\n",
        );
        let default_cfg = Threats::default();
        let summary_cold = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world,
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &default_cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        let viper = summary_cold
            .alerts
            .iter()
            .find(|a| a.friendly_label == "Viper11")
            .expect("2x MiG-29S 22 NM HOT must alert even when friendly is running cold");
        assert!(
            viper.threat.score >= 75,
            "expected >= 75 for 2x MiG-29S 22 NM HOT behind friendly, got {}",
            viper.threat.score
        );
    }

    #[test]
    fn mainstay_and_distant_100nm_locks_never_trigger_critical_alerts() {
        assert!(is_non_combat_aircraft("A-50", "Air+FixedWing"));
        assert!(is_non_combat_aircraft("A-50U", "Air+FixedWing"));
        assert!(is_non_combat_aircraft("E-3A", "Air+FixedWing"));
        assert!(is_non_combat_aircraft("KC-10", "Air+FixedWing"));
        assert!(is_non_combat_aircraft("An-24", "Air+FixedWing"));
        assert!(!is_non_combat_aircraft("MiG-29S", "Air+FixedWing"));
        assert!(!is_non_combat_aircraft("FA-50", "Air+FixedWing"));
        assert!(!is_non_combat_aircraft("A-10C", "Air+FixedWing"));

        let mut world = World::new();
        // Friendly at (500km, 500km).
        // A-50 Mainstay locking Viper11 from 100 NM away (BMS AWACS lock quirk).
        // Also a hostile MiG-29S locking Viper11 from 100 NM away (far outside missile WEZ).
        let n100 = 500_000.0 + 100.0 * NM_TO_METERS;
        let e100 = 500_000.0 + 100.0 * NM_TO_METERS;
        feed(
            &mut world,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,CallSign=Viper11,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 2,T=0|0|7925|0|0|0|500000|{n100}|180,Type=Air+FixedWing,Name=A-50,Coalition=DPRK,Color=Red,CAS=132,Mach=0.64,LockedTarget=1\n\
                 3,T=0|0|8077|0|0|0|{e100}|500000|270,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77,LockedTarget=1\n"
            ),
        );

        let cfg = Threats::default();
        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let hostiles = collect_hostile_fixed_wing(&world, cfg.group_radius_nm, &ctrl, &ov);
        // Only the MiG-29S should be collected; the A-50 Mainstay is filtered out!
        assert_eq!(hostiles.len(), 1);
        assert_eq!(hostiles[0].type_label, "MiG-29S");

        // Neither the A-50 nor a 100 NM MiG-29S lock should trigger a GCI Threat Alert.
        let summary = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world,
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        assert!(
            summary.alerts.is_empty(),
            "expected no alerts for A-50 / 100 NM lock, got {:?}",
            summary.alerts
        );
    }

    #[test]
    fn friendly_flight_alert_label_lists_callsigns_and_pilots_comma_separated() {
        let mut world = World::new();
        let n18 = 500_000.0 + 18.0 * NM_TO_METERS;
        feed(
            &mut world,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,CallSign=Viper11,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 2,T=0|0|7620|0|0|0|500400|500000|0,Type=Air+FixedWing,CallSign=Viper12,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 3,T=0|0|8077|0|0|0|500000|{n18}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77\n"
            ),
        );
        let cfg = Threats::default();
        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let hostiles = collect_hostile_fixed_wing(&world, cfg.group_radius_nm, &ctrl, &ov);
        let summary = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world,
                hostiles: &hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        assert_eq!(summary.alerts.len(), 1);
        assert_eq!(summary.alerts[0].friendly_label, "Viper11, Viper12");

        // Pilot-only pair (typical BMS human flights without CallSign tag).
        let mut world2 = World::new();
        feed(
            &mut world2,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,Pilot=Alpha,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 2,T=0|0|7620|0|0|0|500400|500000|0,Type=Air+FixedWing,Pilot=Bravo,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 3,T=0|0|8077|0|0|0|500000|{n18}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77\n"
            ),
        );
        let hostiles2 = collect_hostile_fixed_wing(&world2, cfg.group_radius_nm, &ctrl, &ov);
        let summary2 = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world2,
                hostiles: &hostiles2,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        assert_eq!(summary2.alerts[0].friendly_label, "Alpha, Bravo");

        // AI pair with neither CallSign nor Pilot falls back to "2× F-16CM-50", never "2x Friendly".
        let mut world3 = World::new();
        feed(
            &mut world3,
            &format!(
                "#1\n\
                 1,T=0|0|7620|0|0|0|500000|500000|0,Type=Air+FixedWing,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 2,T=0|0|7620|0|0|0|500400|500000|0,Type=Air+FixedWing,Name=F-16CM-50,Coalition=U.S.,CAS=160,Mach=0.77\n\
                 3,T=0|0|8077|0|0|0|500000|{n18}|180,Type=Air+FixedWing,Name=MiG-29S,Coalition=DPRK,Color=Red,CAS=160,Mach=0.77\n"
            ),
        );
        let hostiles3 = collect_hostile_fixed_wing(&world3, cfg.group_radius_nm, &ctrl, &ov);
        let summary3 = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world3,
                hostiles: &hostiles3,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov,
            },
            |_| true,
        );
        assert_eq!(summary3.alerts[0].friendly_label, "2\u{00d7} F-16CM-50");

        // Custom callsign overrides flow through to GCI alerts immediately.
        let mut ov_custom = ContactOverrides::default();
        ov_custom.set_callsign(ObjectId(1), Some("Cowboy 1".into()));
        ov_custom.set_callsign(ObjectId(2), Some("Cowboy 2".into()));
        let summary_custom = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world3,
                hostiles: &hostiles3,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &ctrl,
                overrides: &ov_custom,
            },
            |_| true,
        );
        assert_eq!(summary_custom.alerts[0].friendly_label, "Cowboy 1, Cowboy 2");

        // Switching controller to Redfor flips perspective: MiG-29S becomes the alerted friendly
        // and the 2x F-16CM-50 pair becomes the hostile threat!
        let redfor = Controller {
            coalition: "redfor".into(),
            ..Default::default()
        };
        let red_hostiles = collect_hostile_fixed_wing(&world3, cfg.group_radius_nm, &redfor, &ov);
        assert_eq!(red_hostiles.len(), 1);
        assert_eq!(red_hostiles[0].type_label, "F-16CM-50");
        assert_eq!(red_hostiles[0].count, 2);
        let red_alerts = evaluate_gci_alerts(
            &GciAlertContext {
                world: &world3,
                hostiles: &red_hostiles,
                bullseye_world: None,
                mag_var_deg: 0.0,
                cfg: &cfg,
                controller: &redfor,
                overrides: &ov,
            },
            |_| true,
        );
        assert_eq!(red_alerts.alerts.len(), 1);
        assert_eq!(red_alerts.alerts[0].friendly_label, "MiG-29S");
        assert_eq!(red_alerts.alerts[0].threat.type_label, "F-16CM-50");
    }

    #[test]
    fn threat_altitude_formats_in_thousands_brevity() {
        let ft = |f: f32| f / METERS_TO_FT as f32;
        assert_eq!(format_alt_stack(ft(24_200.0), ft(24_200.0)), "24k");
        assert_eq!(format_alt_stack(ft(7_900.0), ft(8_200.0)), "8k");
        assert_eq!(format_alt_stack(ft(500.0), ft(500.0)), "0.5k");
        assert_eq!(format_alt_stack(ft(22_000.0), ft(28_000.0)), "28-22k");
    }
}
