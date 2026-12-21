//! Pure view-model builders assembling HUD overlays, hover cards, group/track inspection
//! snapshots, and right-click context targets from `World`, `DisplayPicture`, and `Camera`.

use glam::DVec2;
use orng_world::{ObjectId, World};

use crate::{cluster, config, gui, tactical, threats, view};

/// Projects world coordinates (meters) into logical GUI pixels.
fn world_to_logical(camera: &view::Camera, scale_factor: f64, world_pos: [f32; 2]) -> [f32; 2] {
    let p = camera.world_to_screen(DVec2::new(world_pos[0] as f64, world_pos[1] as f64));
    [(p.x / scale_factor) as f32, (p.y / scale_factor) as f32]
}

pub fn build_bullseye_hud(
    bullseye_world: Option<DVec2>,
    camera: &view::Camera,
    scale_factor: f64,
) -> Option<gui::BullseyeHud> {
    let be_w = bullseye_world?;
    let be_px = camera.world_to_screen(be_w);
    let view_center_w = camera.screen_to_world(camera.viewport() * 0.5);
    Some(gui::BullseyeHud {
        screen_logical: [
            (be_px.x / scale_factor) as f32,
            (be_px.y / scale_factor) as f32,
        ],
        dist_from_center_nm: tactical::world_distance_nm(view_center_w, be_w),
    })
}

pub fn build_cursor_readout(
    map_cursor: Option<DVec2>,
    braa_ruler: Option<(DVec2, DVec2)>,
    bullseye_world: Option<DVec2>,
    mag_var_deg: f64,
    camera: &view::Camera,
    scale_factor: f64,
) -> Option<gui::CursorReadout> {
    let cursor_px = map_cursor?;
    let cursor_w = camera.screen_to_world(cursor_px);
    let braa = braa_ruler.map(|(start_w, end_w)| {
        (
            tactical::world_bearing_deg(start_w, end_w, mag_var_deg),
            tactical::world_distance_nm(start_w, end_w),
        )
    });
    let bullseye = bullseye_world.map(|be_w| {
        (
            tactical::world_bearing_deg(be_w, cursor_w, mag_var_deg),
            tactical::world_distance_nm(be_w, cursor_w),
        )
    });
    Some(gui::CursorReadout {
        cursor_logical: [
            (cursor_px.x / scale_factor) as f32,
            (cursor_px.y / scale_factor) as f32,
        ],
        bullseye,
        braa,
    })
}

pub fn build_summary_pills(
    picture: &cluster::DisplayPicture,
    hovered: Option<cluster::PickTarget>,
    selected: &[ObjectId],
    scale_factor: f64,
) -> Vec<gui::SummaryPill> {
    let mut pills = Vec::new();
    for (idx, group) in picture.groups.iter().enumerate() {
        let cluster::GroupKind::Summary(s) = &group.kind else {
            continue;
        };
        let is_selected =
            !selected.is_empty() && group.members.iter().any(|m| selected.contains(m));
        pills.push(gui::SummaryPill {
            screen_logical: [
                (group.screen_px.x / scale_factor) as f32,
                (group.screen_px.y / scale_factor) as f32,
            ],
            counts: s.counts,
            is_furball: s.is_furball,
            is_mixed: s.is_mixed,
            primary_color: s.primary_color,
            hovered: hovered == Some(cluster::PickTarget::Group(idx)),
            selected: is_selected,
        });
    }
    pills
}

pub fn build_alert_beacons(
    alerts: &[threats::GciAlert],
    camera: &view::Camera,
    scale_factor: f64,
) -> Vec<gui::AlertBeacon> {
    alerts
        .iter()
        .map(|a| gui::AlertBeacon {
            screen_logical: world_to_logical(camera, scale_factor, a.friendly_pos),
            world_pos: a.friendly_pos,
            ids: a.friendly_ids.clone(),
            offscreen: a.offscreen,
            tier: a.threat.tier,
            locked: a.threat.locked_on_ref,
            score: a.threat.score,
            label: a.friendly_label.clone(),
        })
        .collect()
}

pub fn build_selected_inspect(
    world: Option<&World>,
    selected: &[ObjectId],
    mag_var_deg: f64,
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::SelectedInspect> {
    let world = world?;
    match selected {
        [id] => tactical::snapshot_track(world, *id, mag_var_deg, radar, controller, overrides)
            .map(|t| gui::SelectedInspect::Track(Box::new(t))),
        ids if ids.len() > 1 => {
            build_group_snapshot(world, ids, mag_var_deg, radar, controller, overrides)
                .map(gui::SelectedInspect::Group)
        }
        _ => None,
    }
}

pub fn build_context_target(
    world: &World,
    picture: &cluster::DisplayPicture,
    target: cluster::PickTarget,
    pos_logical: [f32; 2],
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::ContextTarget> {
    match target {
        cluster::PickTarget::Track(id) => {
            let entities = world.entities();
            let row = entities.row_of(id)?;
            let vis = entities.visual()[row];
            let meta = entities.meta()[row];
            let (_, affiliation, color) =
                tactical::resolve_contact_color(world, id, vis, radar, controller, overrides);
            let display_name = tactical::display_name_with(world, id, &meta, overrides);
            Some(gui::ContextTarget::Track {
                id,
                display_name,
                color,
                affiliation,
                overrides: overrides.get(id).cloned().unwrap_or_default(),
                pos_logical,
            })
        }
        cluster::PickTarget::Group(idx) => {
            let group = picture.groups.get(idx)?;
            let title = group_title(&group.kind);
            let members = group
                .members
                .iter()
                .filter_map(|&id| member_row(world, id, radar, controller, overrides))
                .collect();
            Some(gui::ContextTarget::Group {
                title,
                center_world: group.pos,
                members,
                pos_logical,
            })
        }
    }
}

pub fn member_row(
    world: &World,
    id: ObjectId,
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::GroupMemberRow> {
    let entities = world.entities();
    let row = entities.row_of(id)?;
    let kin = world.display_kinematics()[row];
    let vis = entities.visual()[row];
    let flight = entities.flight()[row];
    let meta = entities.meta()[row];

    let (_, _, color) =
        tactical::resolve_contact_color(world, id, vis, radar, controller, overrides);
    let name = tactical::display_name_with(world, id, &meta, overrides);
    let label = if name.is_empty() {
        format!("{id}")
    } else {
        name
    };
    let telemetry = tactical::air_telemetry_line(&kin, &flight).unwrap_or_default();
    Some(gui::GroupMemberRow {
        id,
        label,
        telemetry,
        color,
    })
}

/// Per-frame scope inputs needed to build a contact or formation hover card and threat links.
pub struct HoverCardContext<'a> {
    pub world: &'a World,
    pub picture: &'a cluster::DisplayPicture,
    pub hostiles: &'a [threats::HostileGroup],
    pub bullseye_world: Option<DVec2>,
    pub mag_var_deg: f64,
    pub camera: &'a view::Camera,
    pub scale_factor: f64,
    pub cursor_logical: [f32; 2],
    pub radar: &'a config::Radar,
    pub threats: &'a config::Threats,
    pub controller: &'a config::Controller,
    pub overrides: &'a tactical::ContactOverrides,
}

pub fn build_hover_card(
    target: cluster::PickTarget,
    ctx: &HoverCardContext<'_>,
) -> (Option<gui::HoverCard>, Option<gui::ThreatLinks>) {
    match target {
        cluster::PickTarget::Group(idx) => build_group_hover_card(idx, ctx),
        cluster::PickTarget::Track(id) => build_track_hover_card(id, ctx),
    }
}

fn build_group_hover_card(
    idx: usize,
    ctx: &HoverCardContext<'_>,
) -> (Option<gui::HoverCard>, Option<gui::ThreatLinks>) {
    let Some(group) = ctx.picture.groups.get(idx) else {
        return (None, None);
    };
    const MAX_PREVIEW: usize = 8;
    let members: Vec<_> = group
        .members
        .iter()
        .take(MAX_PREVIEW)
        .filter_map(|&id| member_row(ctx.world, id, ctx.radar, ctx.controller, ctx.overrides))
        .collect();
    let overflow = group.members.len().saturating_sub(MAX_PREVIEW);

    let (ref_world, callouts) = evaluate_group_threats(group, ctx);
    let links = make_threat_links(ctx.camera, ctx.scale_factor, ref_world, &callouts);
    let card = gui::HoverCard {
        cursor_logical: ctx.cursor_logical,
        title: group_title(&group.kind),
        subtitle: None,
        members,
        overflow,
        threats: callouts,
    };
    (Some(card), links)
}

fn evaluate_group_threats(
    group: &cluster::AirGroup,
    ctx: &HoverCardContext<'_>,
) -> ([f32; 2], Vec<threats::ThreatCallout>) {
    if !ctx.threats.enabled || ctx.hostiles.is_empty() {
        return (group.pos, Vec::new());
    }
    let entities = ctx.world.entities();
    let kinematics = ctx.world.display_kinematics();
    let visuals = entities.visual();
    let flights = entities.flight();
    let mut sum_pos = DVec2::ZERO;
    let mut sum_vel = DVec2::ZERO;
    let mut sum_alt = 0.0_f32;
    let mut ref_ids = Vec::new();
    for &id in &group.members {
        let Some(row) = entities.row_of(id) else {
            continue;
        };
        let aff = tactical::resolve_affiliation(
            ctx.world,
            id,
            visuals[row],
            ctx.controller,
            ctx.overrides,
        );
        if aff == tactical::Affiliation::Hostile {
            continue;
        }
        let kin = kinematics[row];
        let fl = flights[row];
        let tas_kt = threats::estimate_tas_kt(kin.cas, kin.alt, fl.tas, fl.mach);
        sum_pos += DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64);
        let (s, c) = (kin.heading as f64).to_radians().sin_cos();
        sum_vel += DVec2::new(s, c) * tas_kt;
        sum_alt += kin.alt;
        ref_ids.push(id);
    }
    if ref_ids.is_empty() {
        return (group.pos, Vec::new());
    }
    let n = ref_ids.len() as f64;
    let centroid = sum_pos / n;
    let callouts = threats::evaluate_threats(
        &threats::ThreatReference {
            pos: centroid,
            vel_kt: sum_vel / n,
            alt_m: sum_alt / ref_ids.len() as f32,
            ids: &ref_ids,
        },
        &threats::ThreatContext {
            hostiles: ctx.hostiles,
            bullseye_world: ctx.bullseye_world,
            mag_var_deg: ctx.mag_var_deg,
            cfg: ctx.threats,
        },
    );
    ([centroid.x as f32, centroid.y as f32], callouts)
}

fn build_track_hover_card(
    id: ObjectId,
    ctx: &HoverCardContext<'_>,
) -> (Option<gui::HoverCard>, Option<gui::ThreatLinks>) {
    if !ctx.threats.enabled || ctx.hostiles.is_empty() {
        return (None, None);
    }
    let entities = ctx.world.entities();
    let Some(row) = entities.row_of(id) else {
        return (None, None);
    };
    let aff = tactical::resolve_affiliation(
        ctx.world,
        id,
        entities.visual()[row],
        ctx.controller,
        ctx.overrides,
    );
    if aff == tactical::Affiliation::Hostile {
        return (None, None);
    }
    let kin = ctx.world.display_kinematics()[row];
    let flight = entities.flight()[row];
    let meta = entities.meta()[row];
    let ref_pos = DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64);
    let (s, c) = (kin.heading as f64).to_radians().sin_cos();
    let ref_tas_kt = threats::estimate_tas_kt(kin.cas, kin.alt, flight.tas, flight.mach);
    let ref_vel_kt = DVec2::new(s, c) * ref_tas_kt;

    let callouts = threats::evaluate_threats(
        &threats::ThreatReference {
            pos: ref_pos,
            vel_kt: ref_vel_kt,
            alt_m: kin.alt,
            ids: &[id],
        },
        &threats::ThreatContext {
            hostiles: ctx.hostiles,
            bullseye_world: ctx.bullseye_world,
            mag_var_deg: ctx.mag_var_deg,
            cfg: ctx.threats,
        },
    );
    if callouts.is_empty() {
        return (None, None);
    }

    let name = tactical::display_name_with(ctx.world, id, &meta, ctx.overrides);
    let title = if name.is_empty() {
        format!("{id}")
    } else {
        name
    };
    let subtitle = tactical::air_telemetry_line(&kin, &flight);
    let links = make_threat_links(ctx.camera, ctx.scale_factor, kin.pos, &callouts);
    let card = gui::HoverCard {
        cursor_logical: ctx.cursor_logical,
        title,
        subtitle,
        members: Vec::new(),
        overflow: 0,
        threats: callouts,
    };
    (Some(card), links)
}

fn make_threat_links(
    camera: &view::Camera,
    scale_factor: f64,
    origin_world: [f32; 2],
    callouts: &[threats::ThreatCallout],
) -> Option<gui::ThreatLinks> {
    if callouts.is_empty() {
        return None;
    }
    Some(gui::ThreatLinks {
        origin_logical: world_to_logical(camera, scale_factor, origin_world),
        targets: callouts
            .iter()
            .map(|t| gui::ThreatLinkTarget {
                rank: t.rank,
                tier: t.tier,
                locked: t.locked_on_ref,
                screen_logical: world_to_logical(camera, scale_factor, t.group_pos),
            })
            .collect(),
    })
}

fn group_title(kind: &cluster::GroupKind) -> String {
    match kind {
        cluster::GroupKind::Kinematic(g) => g.title.clone(),
        cluster::GroupKind::Summary(s) if s.is_furball => {
            format!("Furball ({}F / {}H)", s.counts.friendly, s.counts.hostile)
        }
        cluster::GroupKind::Summary(s) => format!("{} Aircraft", s.counts.total()),
    }
}

pub fn build_group_snapshot(
    world: &World,
    ids: &[ObjectId],
    mag_var_deg: f64,
    radar: &config::Radar,
    controller: &config::Controller,
    overrides: &tactical::ContactOverrides,
) -> Option<gui::GroupSnapshot> {
    let entities = world.entities();
    let mut members = Vec::new();
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut has_friendly = false;
    let mut has_hostile = false;

    for &id in ids {
        let Some(row) = entities.row_of(id) else {
            continue;
        };
        let pos = world.display_kinematics()[row].pos;
        sum_x += pos[0] as f64;
        sum_y += pos[1] as f64;
        let vis = entities.visual()[row];
        match tactical::resolve_affiliation(world, id, vis, controller, overrides) {
            tactical::Affiliation::Friendly => has_friendly = true,
            tactical::Affiliation::Hostile => has_hostile = true,
            _ => (),
        }
        if let Some(m) = member_row(world, id, radar, controller, overrides) {
            members.push(m);
        }
    }
    if members.is_empty() {
        return None;
    }
    let n = members.len() as f64;
    let center = DVec2::new(sum_x / n, sum_y / n);
    let bullseye = tactical::find_bullseye(world).map(|be| {
        let be_w = DVec2::from(be.map(f64::from));
        (
            tactical::world_bearing_deg(be_w, center, mag_var_deg),
            tactical::world_distance_nm(be_w, center),
        )
    });
    let is_furball = has_friendly && has_hostile;
    let title = if is_furball {
        format!("Furball ({} Aircraft)", members.len())
    } else {
        format!("Group ({} Aircraft)", members.len())
    };
    Some(gui::GroupSnapshot {
        title,
        center_world: center.as_vec2().to_array(),
        bullseye,
        is_furball,
        members,
    })
}
