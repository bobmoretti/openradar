//! Heuristic clustering for airborne contacts at medium (kinematic formation) and theater-wide
//! (affiliation summary / furball) zoom levels, with temporal hysteresis to avoid flicker.

use std::collections::HashMap;

use glam::DVec2;
use orng_world::{ObjectId, World};

use crate::config::{Clustering, Color, Controller, Layers, Radar};
use crate::tactical::{
    self, Affiliation, Category, ContactOverrides, METERS_TO_FT, MPS_TO_KNOTS, NM_TO_METERS,
};
use crate::view::Camera;

/// Active clustering tier for the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClusterTier {
    #[default]
    None,
    Kinematic,
    Summary,
}

/// Affiliation counts inside a theater-wide summary / furball cluster.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AffiliationCounts {
    pub friendly: u32,
    pub hostile: u32,
    pub neutral: u32,
    pub unknown: u32,
}

impl AffiliationCounts {
    pub fn total(self) -> u32 {
        self.friendly + self.hostile + self.neutral + self.unknown
    }

    pub fn non_zero_sides(self) -> usize {
        [self.friendly, self.hostile, self.neutral, self.unknown]
            .into_iter()
            .filter(|&n| n > 0)
            .count()
    }
}

/// Medium-zoom formation cluster sharing heading, speed, affiliation, and air category.
#[derive(Clone, Debug)]
pub struct KinematicGroup {
    pub category: Category,
    pub affiliation: Affiliation,
    pub color: [f32; 4],
    pub heading_rad: f32,
    pub cas: f32,
    pub min_alt_m: f32,
    pub max_alt_m: f32,
    pub mean_mach: f32,
    pub title: String,
}

impl KinematicGroup {
    /// Formats flight-level altitude (or high-low stack) + Mach/CAS for line 2 of the datablock.
    pub fn telemetry_line(&self) -> Option<String> {
        let min_fl = ((self.min_alt_m as f64 * METERS_TO_FT) / 100.0)
            .round()
            .max(0.0) as u64;
        let max_fl = ((self.max_alt_m as f64 * METERS_TO_FT) / 100.0)
            .round()
            .max(0.0) as u64;
        let alt = if max_fl.saturating_sub(min_fl) <= 10 {
            format!("{:03}", (min_fl + max_fl) / 2)
        } else {
            format!("{max_fl:03}-{min_fl:03}")
        };
        if self.mean_mach > 0.05 {
            Some(format!("{alt} M{:.2}", self.mean_mach))
        } else if self.cas > 5.0 {
            let kt = (self.cas as f64 * MPS_TO_KNOTS).round() as i64;
            Some(format!("{alt} {kt}kt"))
        } else if max_fl > 0 {
            Some(alt)
        } else {
            None
        }
    }
}

/// Very-low-zoom theater summary or mixed-affiliation furball pill.
#[derive(Clone, Copy, Debug)]
pub struct SummaryGroup {
    pub counts: AffiliationCounts,
    /// True when both Friendly and Hostile aircraft are overlapping in this cluster.
    pub is_furball: bool,
    pub is_mixed: bool,
    pub primary_color: Color,
}

#[derive(Clone, Debug)]
pub enum GroupKind {
    Kinematic(KinematicGroup),
    Summary(SummaryGroup),
}

/// A multi-aircraft cluster displayed on the radar scope.
#[derive(Clone, Debug)]
pub struct AirGroup {
    pub pos: [f32; 2],
    pub screen_px: DVec2,
    pub members: Vec<ObjectId>,
    pub kind: GroupKind,
}

/// Picking result on the current scope display picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickTarget {
    Track(ObjectId),
    Group(usize),
}

/// Display picture built for one frame from `World`, separating individual tracks from clusters.
#[derive(Default)]
pub struct DisplayPicture {
    pub tier: ClusterTier,
    /// Rows in `world.entities()` drawn as individual symbols (all non-air + unclustered air).
    pub single_rows: Vec<usize>,
    /// Multi-ship air clusters (`members.len() >= 2`).
    pub groups: Vec<AirGroup>,
    /// Per-row display position override (`Some(centroid)` if row is inside a cluster).
    row_display_pos: Vec<Option<[f32; 2]>>,
}

impl DisplayPicture {
    /// Returns the world position where entity `row` is visually represented (its own position,
    /// or its enclosing cluster's centroid).
    pub fn display_pos(&self, world: &World, row: usize) -> [f32; 2] {
        self.row_display_pos
            .get(row)
            .copied()
            .flatten()
            .unwrap_or_else(|| world.display_kinematics()[row].pos)
    }

    /// Picks the nearest visible individual track or cluster to `cursor_px`.
    pub fn pick_nearest(
        &self,
        world: &World,
        camera: &Camera,
        cursor_px: DVec2,
        max_dist_px: f64,
    ) -> Option<PickTarget> {
        let entities = world.entities();
        let ids = entities.ids();
        let kinematics = world.display_kinematics();
        let visuals = entities.visual();

        let mut best: Option<(PickTarget, f64)> = None;

        for (idx, group) in self.groups.iter().enumerate() {
            let dist = group.screen_px.distance(cursor_px);
            if dist <= max_dist_px && best.is_none_or(|(_, b)| dist < b) {
                best = Some((PickTarget::Group(idx), dist));
            }
        }

        for &row in &self.single_rows {
            let screen = camera.world_to_screen(DVec2::from(kinematics[row].pos.map(f64::from)));
            let dist = screen.distance(cursor_px);
            if dist > max_dist_px {
                continue;
            }
            let category = tactical::classify_kind(visuals[row].kind);
            let bias = match category {
                Category::FixedWing | Category::RotaryWing | Category::Missile => 0.0,
                Category::Sea | Category::Bullseye => 4.0,
                Category::Ground | Category::Other => 8.0,
            };
            let score = dist + bias;
            if best.is_none_or(|(_, b)| score < b) {
                best = Some((PickTarget::Track(ids[row]), score));
            }
        }

        best.map(|(target, _)| target)
    }
}

/// Persistent clustering history for smooth merge/split hysteresis across frames.
#[derive(Default)]
pub struct ClusterState {
    prev_groups: HashMap<ObjectId, u32>,
    prev_tier: ClusterTier,
}

/// Per-frame inputs needed to cluster visible entities into a [`DisplayPicture`].
pub struct ClusterContext<'a> {
    pub world: &'a World,
    pub camera: &'a Camera,
    pub layers: &'a Layers,
    pub radar: &'a Radar,
    pub cfg: &'a Clustering,
    pub controller: &'a Controller,
    pub overrides: &'a ContactOverrides,
    pub scale_factor: f64,
}

impl ClusterState {
    pub fn reset(&mut self) {
        self.prev_groups.clear();
        self.prev_tier = ClusterTier::None;
    }

    /// Builds the frame's [`DisplayPicture`] and updates hysteresis history.
    pub fn build(&mut self, ctx: &ClusterContext<'_>) -> DisplayPicture {
        let ClusterContext {
            world,
            camera,
            layers,
            radar,
            cfg,
            controller,
            overrides,
            scale_factor,
        } = *ctx;
        let entities = world.entities();
        let len = entities.len();
        let mut pic = DisplayPicture {
            tier: ClusterTier::None,
            single_rows: Vec::with_capacity(len),
            groups: Vec::new(),
            row_display_pos: vec![None; len],
        };

        let logical_px_per_nm = camera.scale() * NM_TO_METERS / scale_factor.max(1e-3);
        let tier = if !layers.clustering {
            ClusterTier::None
        } else if logical_px_per_nm < cfg.summary_below_px_per_nm {
            ClusterTier::Summary
        } else if logical_px_per_nm < cfg.kinematic_below_px_per_nm {
            ClusterTier::Kinematic
        } else {
            ClusterTier::None
        };
        pic.tier = tier;

        let ids = entities.ids();
        let kinematics = world.display_kinematics();
        let visuals = entities.visual();
        let flights = entities.flight();

        if tier == ClusterTier::None {
            for (row, vis) in visuals.iter().enumerate() {
                if tactical::is_visible(vis.kind, layers) {
                    pic.single_rows.push(row);
                }
            }
            self.prev_groups.clear();
            self.prev_tier = tier;
            return pic;
        }

        // Separate visible airborne candidates (FixedWing / RotaryWing) from everything else.
        // Missiles, ground, sea, bullseye, and other contacts always stay unclustered.
        let mut air: Vec<AirCand> = Vec::new();
        for row in 0..len {
            let vis = visuals[row];
            if !tactical::is_visible(vis.kind, layers) {
                continue;
            }
            let (category, affiliation, color) = tactical::resolve_visual_with(
                world,
                ids[row],
                vis,
                radar,
                controller,
                overrides,
            );
            if matches!(category, Category::FixedWing | Category::RotaryWing) {
                let kin = kinematics[row];
                let screen = camera.world_to_screen(DVec2::from(kin.pos.map(f64::from)));
                air.push(AirCand {
                    row,
                    id: ids[row],
                    category,
                    affiliation,
                    color,
                    pos: kin.pos,
                    screen_logical: screen / scale_factor.max(1e-3),
                    heading_deg: (kin.heading as f64).rem_euclid(360.0),
                    cas_kt: kin.cas as f64 * MPS_TO_KNOTS,
                    cas_mps: kin.cas,
                    alt_ft: kin.alt as f64 * METERS_TO_FT,
                    alt_m: kin.alt,
                    mach: flights[row].mach,
                });
            } else {
                pic.single_rows.push(row);
            }
        }

        // Deterministic ordering prevents seed-selection jitter between frames.
        air.sort_by_key(|c| (c.affiliation as u32, c.category as u32, c.id.0));

        let same_tier = self.prev_tier == tier;
        let were_together = |a: ObjectId, b: ObjectId| -> bool {
            if !same_tier {
                return false;
            }
            match (self.prev_groups.get(&a), self.prev_groups.get(&b)) {
                (Some(ga), Some(gb)) => ga == gb,
                _ => false,
            }
        };

        let mut used = vec![false; air.len()];
        let mut next_prev: HashMap<ObjectId, u32> = HashMap::new();
        let mut next_group_id = 1u32;

        for i in 0..air.len() {
            if used[i] {
                continue;
            }
            used[i] = true;
            let mut members = vec![i];
            let mut sum_screen = air[i].screen_logical;

            for j in (i + 1)..air.len() {
                if used[j] {
                    continue;
                }
                let seed = &air[i];
                let cand = &air[j];
                let sticky = were_together(seed.id, cand.id);
                let centroid_screen = sum_screen / members.len() as f64;
                if !is_cluster_compatible(tier, cfg, seed, cand, centroid_screen, sticky) {
                    continue;
                }
                used[j] = true;
                sum_screen += cand.screen_logical;
                members.push(j);
            }

            if members.len() == 1 {
                pic.single_rows.push(air[i].row);
                continue;
            }

            let group_id = next_group_id;
            next_group_id += 1;

            let n = members.len() as f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            let mut member_ids = Vec::with_capacity(members.len());

            for &m in &members {
                let c = &air[m];
                sum_x += c.pos[0] as f64;
                sum_y += c.pos[1] as f64;
                member_ids.push(c.id);
                next_prev.insert(c.id, group_id);
            }

            let pos = [(sum_x / n) as f32, (sum_y / n) as f32];
            let screen_px = camera.world_to_screen(DVec2::new(sum_x / n, sum_y / n));
            for &m in &members {
                pic.row_display_pos[air[m].row] = Some(pos);
            }

            let kind = match tier {
                ClusterTier::Kinematic => {
                    let seed = &air[members[0]];
                    let mut sin_sum = 0.0_f64;
                    let mut cos_sum = 0.0_f64;
                    let mut cas_sum = 0.0_f32;
                    let mut mach_sum = 0.0_f32;
                    let mut min_alt = f32::INFINITY;
                    let mut max_alt = f32::NEG_INFINITY;
                    let mut rows = Vec::with_capacity(members.len());
                    for &m in &members {
                        let c = &air[m];
                        let (s, cs) = c.heading_deg.to_radians().sin_cos();
                        sin_sum += s;
                        cos_sum += cs;
                        cas_sum += c.cas_mps;
                        mach_sum += c.mach;
                        min_alt = min_alt.min(c.alt_m);
                        max_alt = max_alt.max(c.alt_m);
                        rows.push(c.row);
                    }
                    let heading_rad = sin_sum.atan2(cos_sum) as f32;
                    let title = format_group_title(world, &rows, seed.affiliation, overrides);
                    GroupKind::Kinematic(KinematicGroup {
                        category: seed.category,
                        affiliation: seed.affiliation,
                        color: seed.color,
                        heading_rad,
                        cas: cas_sum / members.len() as f32,
                        min_alt_m: min_alt,
                        max_alt_m: max_alt,
                        mean_mach: mach_sum / members.len() as f32,
                        title,
                    })
                }
                ClusterTier::Summary => {
                    let mut counts = AffiliationCounts::default();
                    for &m in &members {
                        match air[m].affiliation {
                            Affiliation::Friendly => counts.friendly += 1,
                            Affiliation::Hostile => counts.hostile += 1,
                            Affiliation::Neutral => counts.neutral += 1,
                            Affiliation::Unknown => counts.unknown += 1,
                        }
                    }
                    let is_furball = counts.friendly > 0 && counts.hostile > 0;
                    let is_mixed = counts.non_zero_sides() > 1;
                    let primary_affiliation = [
                        (counts.hostile, Affiliation::Hostile),
                        (counts.friendly, Affiliation::Friendly),
                        (counts.neutral, Affiliation::Neutral),
                        (counts.unknown, Affiliation::Unknown),
                    ]
                    .into_iter()
                    .max_by_key(|&(cnt, _)| cnt)
                    .map_or(Affiliation::Unknown, |(_, aff)| aff);
                    let primary_color = match primary_affiliation {
                        Affiliation::Friendly => radar.colors.blue,
                        Affiliation::Hostile => radar.colors.red,
                        Affiliation::Neutral => radar.colors.green,
                        Affiliation::Unknown => radar.colors.yellow,
                    };
                    GroupKind::Summary(SummaryGroup {
                        counts,
                        is_furball,
                        is_mixed,
                        primary_color,
                    })
                }
                ClusterTier::None => unreachable!(),
            };

            pic.groups.push(AirGroup {
                pos,
                screen_px,
                members: member_ids,
                kind,
            });
        }

        self.prev_groups = next_prev;
        self.prev_tier = tier;
        pic
    }
}

/// Shortest angular difference in degrees `[0, 180]`.
pub(crate) struct AirCand {
    row: usize,
    id: ObjectId,
    category: Category,
    affiliation: Affiliation,
    color: [f32; 4],
    pos: [f32; 2],
    screen_logical: DVec2,
    heading_deg: f64,
    cas_kt: f64,
    cas_mps: f32,
    alt_ft: f64,
    alt_m: f32,
    mach: f32,
}

fn is_cluster_compatible(
    tier: ClusterTier,
    cfg: &Clustering,
    seed: &AirCand,
    cand: &AirCand,
    centroid_screen: DVec2,
    sticky: bool,
) -> bool {
    match tier {
        ClusterTier::None => false,
        ClusterTier::Summary => {
            let r_lim = cfg.summary_radius_px * if sticky { 1.25 } else { 0.92 };
            seed.screen_logical.distance(cand.screen_logical) <= r_lim
                && centroid_screen.distance(cand.screen_logical) <= r_lim
        }
        ClusterTier::Kinematic => {
            if seed.affiliation != cand.affiliation || seed.category != cand.category {
                return false;
            }
            let r_lim = cfg.radius_px * if sticky { 1.25 } else { 0.90 };
            if seed.screen_logical.distance(cand.screen_logical) > r_lim
                || centroid_screen.distance(cand.screen_logical) > r_lim
            {
                return false;
            }
            let h_lim = cfg.max_heading_diff_deg * if sticky { 1.35 } else { 1.0 };
            if angular_diff_deg(seed.heading_deg, cand.heading_deg) > h_lim {
                return false;
            }
            let s_lim = cfg.max_speed_diff_kt * if sticky { 1.35 } else { 1.0 };
            if (seed.cas_kt - cand.cas_kt).abs() > s_lim {
                return false;
            }
            let a_lim = cfg.max_altitude_diff_ft * if sticky { 1.35 } else { 1.0 };
            !cfg.split_by_altitude || (seed.alt_ft - cand.alt_ft).abs() <= a_lim
        }
    }
}

pub(crate) fn angular_diff_deg(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 { 360.0 - d } else { d }
}

/// Derives a concise tactical label for a kinematic formation (`Viper1 (4)`, `4x F-16C`, etc.).
fn format_group_title(
    world: &World,
    rows: &[usize],
    affiliation: Affiliation,
    overrides: &ContactOverrides,
) -> String {
    let ids = world.entities().ids();
    let metas = world.entities().meta();
    let count = rows.len();

    // 1. Check for a shared flight callsign prefix (e.g. Viper11/Viper12 -> "Viper1 (2)").
    let prefixes: Vec<Option<String>> = rows
        .iter()
        .map(|&r| {
            let cs = overrides
                .get(ids[r])
                .and_then(|ov| ov.callsign.as_deref())
                .unwrap_or_else(|| world.str(metas[r].callsign));
            flight_prefix(cs).map(str::to_owned)
        })
        .collect();
    if let Some(first) = prefixes[0].as_deref()
        && !first.is_empty()
        && prefixes.iter().all(|p| p.as_deref() == Some(first))
    {
        return format!("{first} ({count})");
    }

    // 2. Check if all members share the same aircraft type name.
    let first_name = world.str(metas[rows[0]].name);
    if !first_name.is_empty()
        && rows
            .iter()
            .all(|&r| world.str(metas[r].name) == first_name)
    {
        return format!("{count}x {first_name}");
    }

    // 3. Fallback to affiliation count.
    let label = match affiliation {
        Affiliation::Friendly => "Friendly",
        Affiliation::Hostile => "Hostile",
        Affiliation::Neutral => "Neutral",
        Affiliation::Unknown => "Unknown",
    };
    format!("{count}x {label}")
}

/// Strips a trailing wingman element number from a callsign (`Viper11` -> `Viper1`,
/// `Cowboy 1-2` -> `Cowboy 1`).
fn flight_prefix(callsign: &str) -> Option<&str> {
    let trimmed = callsign.trim();
    if trimmed.len() < 3 {
        return None;
    }
    if let Some((head, tail)) = trimmed.rsplit_once('-')
        && tail.len() == 1
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(head.trim_end());
    }
    let bytes = trimmed.as_bytes();
    let last = *bytes.last()?;
    let prev = bytes[bytes.len() - 2];
    if last.is_ascii_digit() && prev.is_ascii_digit() {
        return Some(&trimmed[..trimmed.len() - 1]);
    }
    None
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

    fn camera_at(px_per_nm: f64) -> Camera {
        let mut cam = Camera::new(DVec2::new(1600.0, 900.0));
        let scale = px_per_nm / NM_TO_METERS;
        cam.zoom_about(DVec2::new(800.0, 450.0), scale.ln());
        cam.set_center(DVec2::new(500_000.0, 500_000.0));
        cam
    }

    #[test]
    fn kinematic_clustering_groups_formations_and_separates_missiles_and_opposing() {
        let mut world = World::new();
        feed(
            &mut world,
            "#1\n\
             1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,CallSign=Viper11,Name=F-16C,Coalition=U.S.,Color=Green,CAS=220,Mach=0.85\n\
             2,T=0|0|7680|0|0|0|501000|500500|95,Type=Air+FixedWing,CallSign=Viper12,Name=F-16C,Coalition=U.S.,Color=Green,CAS=225,Mach=0.86\n\
             3,T=0|0|7620|0|0|0|501500|500500|270,Type=Air+FixedWing,CallSign=Eagle21,Name=F-15C,Coalition=U.S.,Color=Green,CAS=220,Mach=0.85\n\
             4,T=0|0|7620|0|0|0|500500|500200|90,Type=Weapon+Missile,Name=AIM-120C,Coalition=U.S.,Color=Green,CAS=600\n",
        );

        let cam = camera_at(6.0);
        let layers = Layers::default();
        let radar = Radar::default();
        let cfg = Clustering::default();
        let mut state = ClusterState::default();

        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let pic = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert_eq!(pic.tier, ClusterTier::Kinematic);
        assert_eq!(pic.groups.len(), 1);
        assert_eq!(pic.groups[0].members.len(), 2);
        // Opposing Eagle21 + missile AIM-120C stay unclustered.
        assert_eq!(pic.single_rows.len(), 2);
        let GroupKind::Kinematic(g) = &pic.groups[0].kind else {
            panic!("expected kinematic group");
        };
        assert_eq!(g.title, "Viper1 (2)");
        assert_eq!(g.telemetry_line().as_deref(), Some("251 M0.86"));
    }

    #[test]
    fn split_by_altitude_option_controls_vertical_stacking() {
        let mut world = World::new();
        feed(
            &mut world,
            "#1\n\
             1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,Name=F-16C,Coalition=U.S.,CAS=220,Mach=0.85\n\
             2,T=0|0|305|0|0|0|500500|500200|92,Type=Air+FixedWing,Name=F-16C,Coalition=U.S.,CAS=215,Mach=0.82\n",
        );

        let cam = camera_at(6.0);
        let layers = Layers::default();
        let radar = Radar::default();
        let mut cfg = Clustering::default();
        let mut state = ClusterState::default();

        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        cfg.split_by_altitude = true;
        let split = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert!(split.groups.is_empty());
        assert_eq!(split.single_rows.len(), 2);

        cfg.split_by_altitude = false;
        let stacked = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert_eq!(stacked.groups.len(), 1);
        let GroupKind::Kinematic(g) = &stacked.groups[0].kind else {
            panic!("expected kinematic group");
        };
        assert_eq!(g.telemetry_line().as_deref(), Some("250-010 M0.84"));
    }

    #[test]
    fn summary_tier_forms_furball_when_hostiles_and_friendlies_overlap() {
        let mut world = World::new();
        feed(
            &mut world,
            "#1\n\
             1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,Coalition=U.S.,CAS=220\n\
             2,T=0|0|7620|0|0|0|505000|502000|120,Type=Air+FixedWing,Coalition=U.S.,CAS=210\n\
             3,T=0|0|7620|0|0|0|503000|501000|270,Type=Air+FixedWing,Coalition=DPRK,Color=Red,CAS=240\n",
        );

        let cam = camera_at(1.5);
        let layers = Layers::default();
        let radar = Radar::default();
        let cfg = Clustering::default();
        let mut state = ClusterState::default();

        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let pic = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert_eq!(pic.tier, ClusterTier::Summary);
        assert_eq!(pic.groups.len(), 1);
        let GroupKind::Summary(s) = &pic.groups[0].kind else {
            panic!("expected summary group");
        };
        assert!(s.is_furball);
        assert_eq!((s.counts.friendly, s.counts.hostile), (2, 1));
    }

    #[test]
    fn hysteresis_keeps_previously_grouped_pair_together_across_boundary() {
        let mut world = World::new();
        // Start 20 px apart at 6 px/NM (~6.1 km) -> merges (< 38 * 0.90 = 34.2 px).
        feed(
            &mut world,
            "#1\n\
             1,T=0|0|7620|0|0|0|500000|500000|90,Type=Air+FixedWing,Coalition=U.S.,CAS=220\n\
             2,T=0|0|7620|0|0|0|506000|500000|90,Type=Air+FixedWing,Coalition=U.S.,CAS=220\n",
        );
        let cam = camera_at(6.0);
        let layers = Layers::default();
        let radar = Radar::default();
        let cfg = Clustering::default();
        let mut state = ClusterState::default();

        let ctrl = Controller::default();
        let ov = ContactOverrides::default();
        let pic1 = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert_eq!(pic1.groups.len(), 1);

        // Move contact 2 to ~40 px separation (> 34.2 px merge threshold, < 47.5 px split threshold).
        feed(&mut world, "#2\n2,T=||||||512500|500000|\n");
        let pic2 = state.build(&ClusterContext {
            world: &world,
            camera: &cam,
            layers: &layers,
            radar: &radar,
            cfg: &cfg,
            controller: &ctrl,
            overrides: &ov,
            scale_factor: 1.0,
        });
        assert_eq!(pic2.groups.len(), 1, "hysteresis should prevent premature split");
    }
}
