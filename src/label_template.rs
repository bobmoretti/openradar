//! Pre-compiled custom track label templates supporting plain tokens, numeric format
//! specifiers (`{hdg:03}`, `{mach:.2}`, `{be_rng:.1}`), and `{?token:...}` conditionals.

use std::fmt::Write;

use glam::DVec2;
use orng_world::World;

use crate::config::{CategoryLabels, LabelGroup, LabelSlot, LabelSlotConfig, LabelsConfig};
use crate::tactical::{
    self, Affiliation, Category, ContactOverrides, METERS_TO_FT, MPS_TO_KNOTS,
};
use crate::threats;

/// One built-in named template preset in the Label Editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelPreset {
    DefaultGci,
    TacticalBullseye,
    DetailedGci,
    Minimal,
}

impl LabelPreset {
    pub const ALL: [Self; 4] = [
        Self::DefaultGci,
        Self::TacticalBullseye,
        Self::DetailedGci,
        Self::Minimal,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::DefaultGci => "Default GCI",
            Self::TacticalBullseye => "Tactical Bullseye",
            Self::DetailedGci => "Detailed GCI",
            Self::Minimal => "Minimal",
        }
    }

    pub fn category_labels(self, group: LabelGroup) -> CategoryLabels {
        let slot = |fmt: &str, hover_only: bool| LabelSlotConfig {
            format: fmt.to_owned(),
            hover_only,
        };
        let mut c = CategoryLabels::default();
        match (self, group) {
            (
                Self::DefaultGci,
                LabelGroup::FixedWingFriendly
                | LabelGroup::FixedWingHostile
                | LabelGroup::RotaryWing,
            ) => {
                c.right = slot("{name}\n{fl} {spd}", false);
            }
            (Self::DefaultGci, _) => {
                c.right = slot("{name}", false);
            }
            (Self::TacticalBullseye, LabelGroup::FixedWingFriendly) => {
                c.right = slot("{name}\n{fl} {spd}", false);
                c.bottom = slot("{?be:BE {be}}", true);
            }
            (Self::TacticalBullseye, LabelGroup::FixedWingHostile) => {
                c.right = slot("{name}\n{fl} {spd}", false);
                c.bottom = slot("{?be:BE {be}}", false);
            }
            (Self::TacticalBullseye, LabelGroup::RotaryWing) => {
                c.right = slot("{name}\n{fl} {spd}", false);
                c.bottom = slot("{?be:BE {be}}", true);
            }
            (Self::TacticalBullseye, _) => {
                c.right = slot("{name}", false);
                c.bottom = slot("{?be:BE {be}}", true);
            }
            (Self::DetailedGci, LabelGroup::FixedWingFriendly) => {
                c.top = slot("{type}", true);
                c.left = slot("{?fuel:F{fuel:.0}}", false);
                c.right = slot("{name}\n{fl} {spd} {hdg}", false);
                c.bottom = slot("{?be:BE {be}} {?locked:LCK}", false);
            }
            (Self::DetailedGci, LabelGroup::FixedWingHostile) => {
                c.top = slot("{type} {?coalition:({coalition})}", true);
                c.right = slot("{name}\n{fl} {spd} {hdg}", false);
                c.bottom = slot("{?be:BE {be}} {?locked:LCK}", false);
            }
            (Self::DetailedGci, LabelGroup::RotaryWing) => {
                c.right = slot("{name}\n{fl} {cas} {hdg}", false);
                c.bottom = slot("{?be:BE {be}}", true);
            }
            (Self::DetailedGci, LabelGroup::Missile) => {
                c.right = slot("{name}\n{fl} {mach}", false);
            }
            (Self::DetailedGci, _) => {
                c.right = slot("{name}\n{?coalition:{coalition}}", false);
                c.bottom = slot("{?be:BE {be}}", true);
            }
            (Self::Minimal, _) => {
                c.right = slot("{name}", false);
                c.bottom = slot("{fl} {spd} {?be:BE {be}}", true);
            }
        }
        c
    }

    pub fn full_config(self) -> LabelsConfig {
        LabelsConfig {
            fixed_wing_friendly: self.category_labels(LabelGroup::FixedWingFriendly),
            fixed_wing_hostile: self.category_labels(LabelGroup::FixedWingHostile),
            rotary_wing: self.category_labels(LabelGroup::RotaryWing),
            missile: self.category_labels(LabelGroup::Missile),
            ground: self.category_labels(LabelGroup::Ground),
            sea: self.category_labels(LabelGroup::Sea),
            other: self.category_labels(LabelGroup::Other),
        }
    }
}

/// Documentation entry for clickable token chips in the Label Editor.
pub struct TokenDoc {
    pub category: &'static str,
    pub snippet: &'static str,
    pub label: &'static str,
    pub example: &'static str,
}

pub const TOKEN_DOCS: &[TokenDoc] = &[
    TokenDoc { category: "Identity", snippet: "{name}", label: "name", example: "Viper11 (callsign > pilot > type)" },
    TokenDoc { category: "Identity", snippet: "{callsign}", label: "callsign", example: "Viper11" },
    TokenDoc { category: "Identity", snippet: "{type}", label: "type", example: "F-16CM-50" },
    TokenDoc { category: "Identity", snippet: "{pilot}", label: "pilot", example: "Maverick" },
    TokenDoc { category: "Identity", snippet: "{group}", label: "group", example: "Viper" },
    TokenDoc { category: "Identity", snippet: "{coalition}", label: "coalition", example: "U.S." },
    TokenDoc { category: "Identity", snippet: "{country}", label: "country", example: "US" },
    TokenDoc { category: "Identity", snippet: "{aff}", label: "aff", example: "FRD / HST / NEU / UNK" },
    TokenDoc { category: "Identity", snippet: "{id}", label: "id", example: "4a1f" },
    TokenDoc { category: "Kinematics", snippet: "{fl}", label: "fl", example: "240 (hundreds of feet)" },
    TokenDoc { category: "Kinematics", snippet: "{spd}", label: "spd", example: "M0.85 or 380kt" },
    TokenDoc { category: "Kinematics", snippet: "{mach}", label: "mach", example: "M0.85 (or {mach:.2} -> 0.85)" },
    TokenDoc { category: "Kinematics", snippet: "{cas}", label: "cas", example: "380kt (or {cas:.0} -> 380)" },
    TokenDoc { category: "Kinematics", snippet: "{tas}", label: "tas", example: "510kt (or {tas:.0} -> 510)" },
    TokenDoc { category: "Kinematics", snippet: "{alt_ft}", label: "alt_ft", example: "24000 (feet)" },
    TokenDoc { category: "Kinematics", snippet: "{alt_ft_100}", label: "alt_ft_100", example: "24000 (feet floored to 100)" },
    TokenDoc { category: "Kinematics", snippet: "{alt_k}", label: "alt_k", example: "24.0 (thousands of feet)" },
    TokenDoc { category: "Kinematics", snippet: "{hdg}", label: "hdg", example: "090° (or {hdg:03} -> 090)" },
    TokenDoc { category: "Tactical", snippet: "{be}", label: "be", example: "270/45 (bullseye BRG/RNG)" },
    TokenDoc { category: "Tactical", snippet: "{be_brg}", label: "be_brg", example: "270" },
    TokenDoc { category: "Tactical", snippet: "{be_rng}", label: "be_rng", example: "45 (or {be_rng:.1} -> 45.2)" },
    TokenDoc { category: "Tactical", snippet: "{fuel}", label: "fuel", example: "4200 (kg/lb fuel weight)" },
    TokenDoc { category: "Tactical", snippet: "{health}", label: "health", example: "100 (%)" },
    TokenDoc { category: "Tactical", snippet: "{locked}", label: "locked", example: "LCK (when locking a target)" },
    TokenDoc { category: "Conditionals", snippet: "{?be:BE {be}}", label: "?be:...", example: "Only renders if BE exists" },
    TokenDoc { category: "Conditionals", snippet: "{?locked:LCK}", label: "?locked:...", example: "Only renders while locking" },
    TokenDoc { category: "Conditionals", snippet: "{?fuel:F{fuel:.0}}", label: "?fuel:...", example: "Only renders if fuel > 0" },
];

/// Supported template fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldKey {
    Name,
    Callsign,
    TypeName,
    Pilot,
    Group,
    Coalition,
    Country,
    Aff,
    Id,
    Fl,
    AltFt,
    AltFt100,
    AltM,
    AltK,
    Mach,
    Cas,
    Tas,
    Spd,
    Hdg,
    Be,
    BeBrg,
    BeRng,
    Fuel,
    Health,
    Locked,
}

impl FieldKey {
    fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "name" => Some(Self::Name),
            "callsign" => Some(Self::Callsign),
            "type" | "aircraft" => Some(Self::TypeName),
            "pilot" => Some(Self::Pilot),
            "group" => Some(Self::Group),
            "coalition" => Some(Self::Coalition),
            "country" => Some(Self::Country),
            "aff" | "affiliation" => Some(Self::Aff),
            "id" => Some(Self::Id),
            "fl" => Some(Self::Fl),
            "alt_ft" | "alt" => Some(Self::AltFt),
            "alt_ft_100" | "altitude_ft_floor100" => Some(Self::AltFt100),
            "alt_m" => Some(Self::AltM),
            "alt_k" => Some(Self::AltK),
            "mach" => Some(Self::Mach),
            "cas" => Some(Self::Cas),
            "tas" => Some(Self::Tas),
            "spd" | "speed" => Some(Self::Spd),
            "hdg" | "heading" => Some(Self::Hdg),
            "be" | "bullseye" => Some(Self::Be),
            "be_brg" => Some(Self::BeBrg),
            "be_rng" => Some(Self::BeRng),
            "fuel" => Some(Self::Fuel),
            "health" => Some(Self::Health),
            "locked" | "lock" => Some(Self::Locked),
            _ => None,
        }
    }
}

/// Optional numeric format specifier (e.g. `:03`, `:.2`, `:05.1f`, `:d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NumFmt {
    zero_pad: bool,
    width: usize,
    precision: Option<usize>,
}

impl NumFmt {
    fn parse(spec: &str) -> Result<Self, String> {
        let s = spec.trim();
        if s.is_empty() {
            return Err("empty format specifier after ':'".into());
        }
        // Strip optional trailing type char ('f', 'F', 'd').
        let body = s
            .strip_suffix(['f', 'F', 'd'])
            .unwrap_or(s);
        let (width_part, prec_part) = match body.split_once('.') {
            Some((w, p)) => (w, Some(p)),
            None => (body, None),
        };
        let (zero_pad, width_digits) = match width_part.strip_prefix('0') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, width_part),
        };
        let width = if width_digits.is_empty() {
            0
        } else {
            width_digits
                .parse::<usize>()
                .map_err(|_| format!("invalid format width in ':{spec}'"))?
                .min(16)
        };
        let precision = match prec_part {
            Some(p) => Some(
                p.parse::<usize>()
                    .map_err(|_| format!("invalid format precision in ':{spec}'"))?
                    .min(6),
            ),
            None => s.ends_with('d').then_some(0),
        };
        Ok(Self {
            zero_pad,
            width,
            precision,
        })
    }

    fn format_f64(self, value: f64, out: &mut String) {
        let prec = self.precision.unwrap_or(0);
        if self.zero_pad && self.width > 0 {
            let _ = write!(out, "{value:0width$.prec$}", width = self.width);
        } else if self.width > 0 {
            let _ = write!(out, "{value:width$.prec$}", width = self.width);
        } else {
            let _ = write!(out, "{value:.prec$}");
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Literal(String),
    Field(FieldKey, Option<NumFmt>),
    Cond(FieldKey, Vec<Node>),
}

/// Pre-compiled label template for a single slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledTemplate {
    nodes: Vec<Node>,
}

impl CompiledTemplate {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Parses `src` into a pre-compiled template or returns a descriptive syntax error.
    pub fn parse(src: &str) -> Result<Self, String> {
        let bytes = src.as_bytes();
        let (nodes, next) = parse_nodes(src, bytes, 0, false)?;
        if next < bytes.len() {
            return Err("unexpected closing '}'".into());
        }
        Ok(Self { nodes })
    }

    /// Evaluates the template against `ctx`, splitting into non-empty cleaned lines.
    pub fn render(&self, ctx: &LabelContext<'_>) -> Vec<String> {
        if self.nodes.is_empty() {
            return Vec::new();
        }
        let mut raw = String::with_capacity(48);
        eval_nodes(&self.nodes, ctx, &mut raw);
        raw.split('\n')
            .map(collapse_spaces)
            .filter(|line| !line.is_empty())
            .collect()
    }
}

fn parse_nodes(src: &str, bytes: &[u8], mut i: usize, stop_on_close: bool) -> Result<(Vec<Node>, usize), String> {
    let mut nodes = Vec::new();
    let mut lit = String::new();

    let flush_lit = |lit: &mut String, nodes: &mut Vec<Node>| {
        if !lit.is_empty() {
            nodes.push(Node::Literal(std::mem::take(lit)));
        }
    };

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                    lit.push('{');
                    i += 2;
                    continue;
                }
                flush_lit(&mut lit, &mut nodes);
                i += 1;
                if i < bytes.len() && bytes[i] == b'?' {
                    // Conditional block: `{?field:...}`
                    i += 1;
                    let start = i;
                    while i < bytes.len() && bytes[i] != b':' && bytes[i] != b'}' {
                        i += 1;
                    }
                    if i >= bytes.len() || bytes[i] != b':' {
                        return Err("conditional block must use '{?token:content}'".into());
                    }
                    let key_str = &src[start..i];
                    let key = FieldKey::parse(key_str)
                        .ok_or_else(|| format!("unknown token '{{{key_str}}}'"))?;
                    i += 1; // skip ':'
                    let (inner, after) = parse_nodes(src, bytes, i, true)?;
                    if after >= bytes.len() || bytes[after] != b'}' {
                        return Err(format!("unclosed conditional '{{?{key_str}:...'"));
                    }
                    nodes.push(Node::Cond(key, inner));
                    i = after + 1;
                } else {
                    // Field placeholder: `{token}` or `{token:spec}`
                    let start = i;
                    while i < bytes.len() && bytes[i] != b'}' && bytes[i] != b'{' {
                        i += 1;
                    }
                    if i >= bytes.len() || bytes[i] != b'}' {
                        return Err("unclosed '{' in template".into());
                    }
                    let expr = &src[start..i];
                    let (field_name, fmt) = match expr.split_once(':') {
                        Some((name, spec)) => (name, Some(NumFmt::parse(spec)?)),
                        None => (expr, None),
                    };
                    let key = FieldKey::parse(field_name)
                        .ok_or_else(|| format!("unknown token '{{{field_name}}}'"))?;
                    nodes.push(Node::Field(key, fmt));
                    i += 1;
                }
            }
            b'}' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'}' && !stop_on_close {
                    lit.push('}');
                    i += 2;
                    continue;
                }
                if stop_on_close {
                    flush_lit(&mut lit, &mut nodes);
                    return Ok((nodes, i));
                }
                return Err("unmatched '}' (use '}}' for a literal brace)".into());
            }
            _ => {
                let ch = src[i..].chars().next().unwrap();
                lit.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    if stop_on_close {
        return Err("unclosed '{' in conditional block".into());
    }
    flush_lit(&mut lit, &mut nodes);
    Ok((nodes, i))
}

fn eval_nodes(nodes: &[Node], ctx: &LabelContext<'_>, out: &mut String) {
    for node in nodes {
        match node {
            Node::Literal(s) => out.push_str(s),
            Node::Field(key, fmt) => ctx.write_field(*key, *fmt, out),
            Node::Cond(key, inner) => {
                if ctx.has_field(*key) {
                    eval_nodes(inner, ctx, out);
                }
            }
        }
    }
}

fn collapse_spaces(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut prev_space = true;
    for ch in line.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// All track data needed to evaluate any label template for one contact.
pub struct LabelContext<'a> {
    pub name: String,
    pub callsign: &'a str,
    pub type_name: &'a str,
    pub pilot: &'a str,
    pub group: &'a str,
    pub coalition: &'a str,
    pub country: &'a str,
    pub affiliation: Affiliation,
    pub id_hex: String,
    pub alt_m: Option<f64>,
    pub mach: Option<f64>,
    pub cas_kt: Option<f64>,
    pub tas_kt: Option<f64>,
    pub hdg_deg: Option<f64>,
    pub bullseye: Option<(f64, f64)>,
    pub fuel: Option<f64>,
    pub health: Option<f64>,
    pub locked: bool,
}

impl<'a> LabelContext<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn from_world(
        world: &'a World,
        row: usize,
        affiliation: Affiliation,
        bullseye_world: Option<DVec2>,
        mag_var_deg: f64,
        overrides: &'a ContactOverrides,
        locked: bool,
    ) -> Self {
        let entities = world.entities();
        let id = entities.ids()[row];
        let kin = world.display_kinematics()[row];
        let vis = entities.visual()[row];
        let flight = entities.flight()[row];
        let meta = entities.meta()[row];

        let name = tactical::display_name_with(world, id, &meta, overrides);
        let callsign = overrides
            .get(id)
            .and_then(|o| o.callsign.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| world.str(meta.callsign));
        let type_name = world.str(meta.name);
        let pilot = world.str(meta.pilot);
        let group = world.str(meta.group);
        let coalition = world.str(vis.coalition);
        let country = world.str(meta.country);

        let category = tactical::classify_kind(vis.kind);
        let is_air_or_msl = matches!(
            category,
            Category::FixedWing | Category::RotaryWing | Category::Missile
        );
        let alt_m = (is_air_or_msl && kin.alt.is_finite() && kin.alt > 1.0).then_some(kin.alt as f64);
        let mach = (flight.mach.is_finite() && flight.mach > 0.05).then_some(flight.mach as f64);
        let cas_kt =
            (kin.cas.is_finite() && kin.cas > 5.0).then_some(kin.cas as f64 * MPS_TO_KNOTS);
        let tas_val = threats::estimate_tas_kt(kin.cas, kin.alt, flight.tas, flight.mach);
        let tas_kt = (is_air_or_msl && tas_val > 10.0).then_some(tas_val);
        let hdg_deg = (is_air_or_msl && kin.heading.is_finite())
            .then_some((kin.heading as f64 - mag_var_deg).rem_euclid(360.0));
        let bullseye = bullseye_world.map(|be| {
            let pos = DVec2::new(kin.pos[0] as f64, kin.pos[1] as f64);
            (
                tactical::world_bearing_deg(be, pos, mag_var_deg),
                tactical::world_distance_nm(be, pos),
            )
        });
        let fuel = (flight.fuel_weight.is_finite() && flight.fuel_weight > 0.0)
            .then_some(flight.fuel_weight as f64);
        let health = (flight.health.is_finite() && flight.health > 0.0)
            .then_some((flight.health as f64 * 100.0).clamp(0.0, 100.0));

        Self {
            name,
            callsign,
            type_name,
            pilot,
            group,
            coalition,
            country,
            affiliation,
            id_hex: format!("{id}"),
            alt_m,
            mach,
            cas_kt,
            tas_kt,
            hdg_deg,
            bullseye,
            fuel,
            health,
            locked,
        }
    }

    /// Realistic sample contact used for live preview inside the 3x3 Label Editor.
    pub fn sample(group: LabelGroup) -> Self {
        match group {
            LabelGroup::FixedWingFriendly => Self {
                name: "Viper11".into(),
                callsign: "Viper11",
                type_name: "F-16CM-50",
                pilot: "Maverick",
                group: "Viper",
                coalition: "U.S.",
                country: "US",
                affiliation: Affiliation::Friendly,
                id_hex: "1a4f".into(),
                alt_m: Some(7315.2),
                mach: Some(0.86),
                cas_kt: Some(382.0),
                tas_kt: Some(524.0),
                hdg_deg: Some(45.0),
                bullseye: Some((270.0, 42.4)),
                fuel: Some(4250.0),
                health: Some(100.0),
                locked: true,
            },
            LabelGroup::FixedWingHostile => Self {
                name: "MiG-29S".into(),
                callsign: "",
                type_name: "MiG-29S",
                pilot: "",
                group: "Bandit1",
                coalition: "DPRK",
                country: "KP",
                affiliation: Affiliation::Hostile,
                id_hex: "2b8e".into(),
                alt_m: Some(8534.4),
                mach: Some(1.12),
                cas_kt: Some(465.0),
                tas_kt: Some(655.0),
                hdg_deg: Some(215.0),
                bullseye: Some((15.0, 68.0)),
                fuel: None,
                health: Some(100.0),
                locked: true,
            },
            LabelGroup::RotaryWing => Self {
                name: "Apache21".into(),
                callsign: "Apache21",
                type_name: "AH-64D",
                pilot: "Reaper",
                group: "Apache",
                coalition: "U.S.",
                country: "US",
                affiliation: Affiliation::Friendly,
                id_hex: "3c10".into(),
                alt_m: Some(304.8),
                mach: None,
                cas_kt: Some(118.0),
                tas_kt: Some(122.0),
                hdg_deg: Some(355.0),
                bullseye: Some((190.0, 18.2)),
                fuel: Some(1100.0),
                health: Some(100.0),
                locked: false,
            },
            LabelGroup::Missile => Self {
                name: "AIM-120C".into(),
                callsign: "",
                type_name: "AIM-120C",
                pilot: "",
                group: "",
                coalition: "U.S.",
                country: "US",
                affiliation: Affiliation::Friendly,
                id_hex: "9e01".into(),
                alt_m: Some(9144.0),
                mach: Some(3.45),
                cas_kt: None,
                tas_kt: Some(1980.0),
                hdg_deg: Some(38.0),
                bullseye: Some((305.0, 31.0)),
                fuel: None,
                health: None,
                locked: false,
            },
            LabelGroup::Ground => Self {
                name: "SA-6".into(),
                callsign: "",
                type_name: "SA-6",
                pilot: "",
                group: "SAM-North",
                coalition: "DPRK",
                country: "KP",
                affiliation: Affiliation::Hostile,
                id_hex: "4102".into(),
                alt_m: None,
                mach: None,
                cas_kt: None,
                tas_kt: None,
                hdg_deg: None,
                bullseye: Some((350.0, 52.0)),
                fuel: None,
                health: Some(100.0),
                locked: true,
            },
            LabelGroup::Sea => Self {
                name: "CVN-73".into(),
                callsign: "Washington",
                type_name: "CVN-73",
                pilot: "",
                group: "CSG-5",
                coalition: "U.S.",
                country: "US",
                affiliation: Affiliation::Friendly,
                id_hex: "5108".into(),
                alt_m: None,
                mach: None,
                cas_kt: Some(22.0),
                tas_kt: None,
                hdg_deg: Some(140.0),
                bullseye: Some((135.0, 88.0)),
                fuel: None,
                health: Some(100.0),
                locked: false,
            },
            LabelGroup::Other => Self {
                name: "Chaff".into(),
                callsign: "",
                type_name: "Chaff",
                pilot: "",
                group: "",
                coalition: "",
                country: "",
                affiliation: Affiliation::Unknown,
                id_hex: "f001".into(),
                alt_m: Some(6100.0),
                mach: None,
                cas_kt: None,
                tas_kt: None,
                hdg_deg: None,
                bullseye: Some((268.0, 41.0)),
                fuel: None,
                health: None,
                locked: false,
            },
        }
    }

    fn has_field(&self, key: FieldKey) -> bool {
        match key {
            FieldKey::Name => !self.name.is_empty(),
            FieldKey::Callsign => !self.callsign.is_empty(),
            FieldKey::TypeName => !self.type_name.is_empty(),
            FieldKey::Pilot => !self.pilot.is_empty(),
            FieldKey::Group => !self.group.is_empty(),
            FieldKey::Coalition => !self.coalition.is_empty(),
            FieldKey::Country => !self.country.is_empty(),
            FieldKey::Aff | FieldKey::Id => true,
            FieldKey::Fl
            | FieldKey::AltFt
            | FieldKey::AltFt100
            | FieldKey::AltM
            | FieldKey::AltK => self.alt_m.is_some(),
            FieldKey::Mach => self.mach.is_some(),
            FieldKey::Cas => self.cas_kt.is_some(),
            FieldKey::Tas => self.tas_kt.is_some(),
            FieldKey::Spd => self.mach.is_some() || self.cas_kt.is_some(),
            FieldKey::Hdg => self.hdg_deg.is_some(),
            FieldKey::Be | FieldKey::BeBrg | FieldKey::BeRng => self.bullseye.is_some(),
            FieldKey::Fuel => self.fuel.is_some(),
            FieldKey::Health => self.health.is_some(),
            FieldKey::Locked => self.locked,
        }
    }

    fn write_field(&self, key: FieldKey, fmt: Option<NumFmt>, out: &mut String) {
        match key {
            FieldKey::Name => out.push_str(&self.name),
            FieldKey::Callsign => out.push_str(self.callsign),
            FieldKey::TypeName => out.push_str(self.type_name),
            FieldKey::Pilot => out.push_str(self.pilot),
            FieldKey::Group => out.push_str(self.group),
            FieldKey::Coalition => out.push_str(self.coalition),
            FieldKey::Country => out.push_str(self.country),
            FieldKey::Aff => out.push_str(match self.affiliation {
                Affiliation::Friendly => "FRD",
                Affiliation::Hostile => "HST",
                Affiliation::Neutral => "NEU",
                Affiliation::Unknown => "UNK",
            }),
            FieldKey::Id => out.push_str(&self.id_hex),
            FieldKey::Fl => {
                let Some(alt_m) = self.alt_m else { return };
                let fl = (alt_m * METERS_TO_FT / 100.0).round().max(0.0);
                match fmt {
                    Some(f) => f.format_f64(fl, out),
                    None => {
                        let _ = write!(out, "{:03}", fl as u64);
                    }
                }
            }
            FieldKey::AltFt => {
                let Some(alt_m) = self.alt_m else { return };
                let ft = (alt_m * METERS_TO_FT).max(0.0);
                match fmt {
                    Some(f) => f.format_f64(ft, out),
                    None => {
                        let _ = write!(out, "{:.0}", ft.round());
                    }
                }
            }
            FieldKey::AltFt100 => {
                let Some(alt_m) = self.alt_m else { return };
                let ft = ((alt_m * METERS_TO_FT).max(0.0) / 100.0).floor() * 100.0;
                match fmt {
                    Some(f) => f.format_f64(ft, out),
                    None => {
                        let _ = write!(out, "{ft:.0}");
                    }
                }
            }
            FieldKey::AltM => {
                let Some(alt_m) = self.alt_m else { return };
                match fmt {
                    Some(f) => f.format_f64(alt_m, out),
                    None => {
                        let _ = write!(out, "{:.0}", alt_m.round());
                    }
                }
            }
            FieldKey::AltK => {
                let Some(alt_m) = self.alt_m else { return };
                let k = (alt_m * METERS_TO_FT) / 1000.0;
                match fmt {
                    Some(f) => f.format_f64(k, out),
                    None => {
                        let _ = write!(out, "{k:.1}");
                    }
                }
            }
            FieldKey::Mach => {
                let Some(m) = self.mach else { return };
                match fmt {
                    Some(f) => f.format_f64(m, out),
                    None => {
                        let _ = write!(out, "M{m:.2}");
                    }
                }
            }
            FieldKey::Cas => {
                let Some(kt) = self.cas_kt else { return };
                match fmt {
                    Some(f) => f.format_f64(kt, out),
                    None => {
                        let _ = write!(out, "{}kt", kt.round() as i64);
                    }
                }
            }
            FieldKey::Tas => {
                let Some(kt) = self.tas_kt else { return };
                match fmt {
                    Some(f) => f.format_f64(kt, out),
                    None => {
                        let _ = write!(out, "{}kt", kt.round() as i64);
                    }
                }
            }
            FieldKey::Spd => {
                if let Some(m) = self.mach {
                    let _ = write!(out, "M{m:.2}");
                } else if let Some(kt) = self.cas_kt {
                    let _ = write!(out, "{}kt", kt.round() as i64);
                }
            }
            FieldKey::Hdg => {
                let Some(hdg) = self.hdg_deg else { return };
                match fmt {
                    Some(f) => f.format_f64(hdg, out),
                    None => {
                        let deg = hdg.round().rem_euclid(360.0);
                        let _ = write!(out, "{deg:03.0}\u{00b0}");
                    }
                }
            }
            FieldKey::Be => {
                let Some((brg, rng)) = self.bullseye else {
                    return;
                };
                let b = brg.round().rem_euclid(360.0);
                let _ = write!(out, "{b:03.0}/{rng:.0}");
            }
            FieldKey::BeBrg => {
                let Some((brg, _)) = self.bullseye else {
                    return;
                };
                match fmt {
                    Some(f) => f.format_f64(brg.round().rem_euclid(360.0), out),
                    None => {
                        let _ = write!(out, "{:03.0}", brg.round().rem_euclid(360.0));
                    }
                }
            }
            FieldKey::BeRng => {
                let Some((_, rng)) = self.bullseye else {
                    return;
                };
                match fmt {
                    Some(f) => f.format_f64(rng, out),
                    None => {
                        let _ = write!(out, "{rng:.0}");
                    }
                }
            }
            FieldKey::Fuel => {
                let Some(fuel) = self.fuel else { return };
                match fmt {
                    Some(f) => f.format_f64(fuel, out),
                    None => {
                        let _ = write!(out, "{:.0}", fuel.round());
                    }
                }
            }
            FieldKey::Health => {
                let Some(hp) = self.health else { return };
                match fmt {
                    Some(f) => f.format_f64(hp, out),
                    None => {
                        let _ = write!(out, "{:.0}%", hp.round());
                    }
                }
            }
            FieldKey::Locked => {
                if self.locked {
                    out.push_str("LCK");
                }
            }
        }
    }
}

/// One compiled slot ready for fast per-frame rendering.
#[derive(Clone, Debug)]
pub struct CompiledSlot {
    pub slot: LabelSlot,
    pub hover_only: bool,
    pub template: CompiledTemplate,
}

/// Pre-compiled template cache for all 7 [`LabelGroup`]s.
#[derive(Clone, Debug)]
pub struct CompiledLabelSet {
    groups: [Vec<CompiledSlot>; 7],
}

impl CompiledLabelSet {
    pub fn compile(cfg: &LabelsConfig) -> Self {
        let groups = LabelGroup::ALL.map(|g| {
            let cat = cfg.group(g);
            let mut slots = Vec::new();
            for slot in LabelSlot::ALL {
                let slot_cfg = cat.slot(slot);
                if slot_cfg.format.trim().is_empty() {
                    continue;
                }
                let Ok(template) = CompiledTemplate::parse(&slot_cfg.format) else {
                    continue;
                };
                if template.is_empty() {
                    continue;
                }
                slots.push(CompiledSlot {
                    slot,
                    hover_only: slot_cfg.hover_only,
                    template,
                });
            }
            slots
        });
        Self { groups }
    }

    pub fn slots_for(&self, category: Category, affiliation: Affiliation) -> &[CompiledSlot] {
        let group = LabelGroup::for_contact(category, affiliation);
        &self.groups[group.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_tokens_format_specifiers_and_conditionals() {
        let ctx = LabelContext::sample(LabelGroup::FixedWingFriendly);

        let tpl = CompiledTemplate::parse("{name}\n{fl} {spd} {hdg:03}").unwrap();
        assert_eq!(tpl.render(&ctx), vec!["Viper11", "240 M0.86 045"]);

        let fmt = CompiledTemplate::parse("M{mach:.2} {be_brg:03}/{be_rng:.1f}").unwrap();
        assert_eq!(fmt.render(&ctx), vec!["M0.86 270/42.4"]);

        let floor_ctx = LabelContext {
            alt_m: Some(24_606.0 / METERS_TO_FT), // 24,606 ft -> 24600
            ..LabelContext::sample(LabelGroup::FixedWingFriendly)
        };
        let floor_tpl = CompiledTemplate::parse("{alt_ft_100}ft").unwrap();
        assert_eq!(floor_tpl.render(&floor_ctx), vec!["24600ft"]);

        let cond = CompiledTemplate::parse("{?be:BE {be}} {?locked:LCK} {?fuel:F{fuel:.0}}").unwrap();
        assert_eq!(cond.render(&ctx), vec!["BE 270/42 LCK F4250"]);

        // Missing fields collapse cleanly without leaving stray prefixes or blank lines.
        let sam = LabelContext::sample(LabelGroup::Ground);
        let sam_tpl =
            CompiledTemplate::parse("{name}\n{fl} {spd}\n{?fuel:F{fuel:.0}}\n{?be:BE {be}}")
                .unwrap();
        assert_eq!(sam_tpl.render(&sam), vec!["SA-6", "BE 350/52"]);
    }

    #[test]
    fn rejects_invalid_tokens_and_syntax() {
        assert!(CompiledTemplate::parse("{unknown_field}").is_err());
        assert!(CompiledTemplate::parse("{name").is_err());
        assert!(CompiledTemplate::parse("bad } brace").is_err());
        assert!(CompiledTemplate::parse("{?be}").is_err());
        assert!(CompiledTemplate::parse("{hdg:abc}").is_err());
        // Escaped braces work cleanly.
        let esc = CompiledTemplate::parse("{{{name}}}").unwrap();
        let ctx = LabelContext::sample(LabelGroup::FixedWingFriendly);
        assert_eq!(esc.render(&ctx), vec!["{Viper11}"]);
    }

    #[test]
    fn all_presets_compile_cleanly() {
        for preset in LabelPreset::ALL {
            let cfg = preset.full_config();
            for group in LabelGroup::ALL {
                let cat = cfg.group(group);
                for slot in LabelSlot::ALL {
                    let s = cat.slot(slot);
                    if !s.format.is_empty() {
                        assert!(
                            CompiledTemplate::parse(&s.format).is_ok(),
                            "preset {:?} {:?} {:?} failed: {}",
                            preset,
                            group,
                            slot,
                            s.format
                        );
                    }
                }
            }
        }
    }
}
