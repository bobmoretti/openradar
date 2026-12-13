//! Parses Falcon BMS mission / DTC `.ini` files for steerpoint lines and PPT threat rings.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use crate::theater::BMS_FT_PER_M;

const BMS_NUM_LINES: usize = 4;
const BMS_LINE_POINTS: usize = 6;
const BMS_NUM_THREATS: usize = 15;

/// A pre-planned threat ring from `[STPT] ppt_0..14`.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreatRing {
    /// World coordinates in meters `(east, north)`.
    pub center: [f32; 2],
    /// Threat radius in meters (`0.0` for point-only markers).
    pub radius_m: f32,
    pub name: String,
}

/// Steerpoint polylines and PPT threat rings loaded from a Falcon BMS `.ini` file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MissionAnnotations {
    pub name: String,
    /// Up to 4 polylines, each a sequence of world-space `(east, north)` points in meters.
    pub lines: Vec<Vec<[f32; 2]>>,
    pub threats: Vec<ThreatRing>,
}

impl MissionAnnotations {
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Ok(Self::parse(&text, name))
    }

    pub fn parse(text: &str, name: String) -> Self {
        let mut stpt: HashMap<String, &str> = HashMap::new();
        let mut in_stpt = false;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let section = line[1..line.len() - 1].trim();
                in_stpt = section.eq_ignore_ascii_case("STPT");
                continue;
            }
            if in_stpt && let Some((key, value)) = line.split_once('=') {
                stpt.insert(key.trim().to_ascii_lowercase(), value.trim());
            }
        }

        let mut lines = Vec::new();
        for i in 0..BMS_NUM_LINES {
            let mut poly = Vec::new();
            for j in 0..BMS_LINE_POINTS {
                let key = format!("linestpt_{}", i * BMS_LINE_POINTS + j);
                let Some(val) = stpt.get(&key) else {
                    continue;
                };
                let mut parts = val.split(',');
                let Some(v_ft) = parts.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
                    continue;
                };
                let Some(u_ft) = parts.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
                    continue;
                };
                let x = u_ft / BMS_FT_PER_M;
                let y = v_ft / BMS_FT_PER_M;
                if x > 1.0 && y > 1.0 {
                    poly.push([x as f32, y as f32]);
                }
            }
            if poly.len() >= 2 {
                lines.push(poly);
            }
        }

        let mut threats = Vec::new();
        for i in 0..BMS_NUM_THREATS {
            let key = format!("ppt_{i}");
            let Some(val) = stpt.get(&key) else {
                continue;
            };
            let mut parts = val.split(',');
            let Some(v_ft) = parts.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
                continue;
            };
            let Some(u_ft) = parts.next().and_then(|s| s.trim().parse::<f64>().ok()) else {
                continue;
            };
            let _alt = parts.next();
            let radius_ft = parts
                .next()
                .and_then(|s| s.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let threat_name = parts.next().map_or("", str::trim).to_owned();
            let x = u_ft / BMS_FT_PER_M;
            let y = v_ft / BMS_FT_PER_M;
            if x > 1.0 && y > 1.0 {
                let radius_m = if radius_ft >= 1.0 {
                    (radius_ft / BMS_FT_PER_M) as f32
                } else {
                    0.0
                };
                threats.push(ThreatRing {
                    center: [x as f32, y as f32],
                    radius_m,
                    name: threat_name,
                });
            }
        }

        Self {
            name,
            lines,
            threats,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bms_stpt_lines_and_ppt_threats() {
        let sample = "\
[MISSION]
title=Auto Save
[STPT]
ppt_0=1042224.000000, 1882999.250000, 0.000000, 303805.781250, PAT
ppt_1=0.000000, 0.000000, 0.000000, 0.000000,
ppt_2=2012769.000000, 1548638.375000, 0.000000, 164055.125000, SA2
lineSTPT_0=1458421.250000, 1134529.500000, 0.000000
lineSTPT_1=1452549.000000, 1318919.875000, 0.000000
lineSTPT_2=0.000000, 0.000000, 0.000000
lineSTPT_6=0.000000, 0.000000, 0.000000
";
        let ann = MissionAnnotations::parse(sample, "test.ini".into());
        assert_eq!(ann.name, "test.ini");
        assert_eq!(ann.lines.len(), 1);
        assert_eq!(ann.lines[0].len(), 2);
        assert!((ann.lines[0][0][0] - (1_134_529.5 / BMS_FT_PER_M) as f32).abs() < 1.0);
        assert!((ann.lines[0][0][1] - (1_458_421.25 / BMS_FT_PER_M) as f32).abs() < 1.0);

        assert_eq!(ann.threats.len(), 2);
        assert_eq!(ann.threats[0].name, "PAT");
        assert!((ann.threats[0].radius_m - (303_805.781_25 / BMS_FT_PER_M) as f32).abs() < 1.0);
        assert_eq!(ann.threats[1].name, "SA2");
    }
}
