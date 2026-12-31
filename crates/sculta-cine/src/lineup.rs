//! `sculta lineup`: models side by side at one scale and in one light, to see whether they look
//! made by the same hand.

use crate::shot::Shot;
use crate::Scene;
use serde_json::{json, Map, Value};
use std::path::Path;

/// A shot of the models standing in rows, and its scene. Needs at least one.
/// `mood` lights them; with `ps1` they are drawn in the PS1 look instead of the low-poly one.
pub fn lineup(glbs: &[String], width: usize, height: usize, mood: &str, ps1: bool) -> Result<(Shot, Scene, Vec<[f32; 3]>), String> {
    if glbs.is_empty() || glbs.len() > 100 {
        return Err("give 1 to 100 .glb files".into());
    }
    let models: Vec<Value> = glbs.iter().enumerate().map(|(i, g)| json!({"glb": g, "group": format!("m{i}")})).collect();
    let make = |groups: Map<String, Value>, eye: [f32; 3], target: [f32; 3]| -> Result<Shot, String> {
        let mut file = json!({
            "width": width, "height": height, "frames": [1, 1], "models": models, "groups": groups,
            "cameras": [{"start": 1, "lens": 60, "eye": eye, "target": target}]
        });
        if ps1 {
            let light = crate::lowpoly::preset(serde_json::from_value(json!(mood)).map_err(|e| format!("mood: {e}"))?);
            file["style"] = json!("ps1");
            for key in ["world", "lights"] {
                file[key] = light[key].clone();
            }
        } else {
            file["style"] = json!("lowpoly");
            file["lowpoly"] = json!({ "mood": mood });
        }
        let shot = crate::parse_shot(&file.to_string(), None)?;
        shot.validate()?;
        Ok(shot)
    };
    let nowhere = glbs.iter().enumerate().map(|(i, _)| (format!("m{i}"), json!({}))).collect();
    let mut scene = crate::load_scene(&make(nowhere, [0.0, -10.0, 5.0], [0.0; 3])?, Path::new(""))?;

    let mut boxes = vec![[[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]]; glbs.len()];
    for part in &scene.parts {
        let Some(i) = part.group.as_deref().and_then(|g| g[1..].parse::<usize>().ok()) else { continue };
        for p in &part.pos {
            for k in 0..3 {
                boxes[i][0][k] = boxes[i][0][k].min(p[k]);
                boxes[i][1][k] = boxes[i][1][k].max(p[k]);
            }
        }
    }
    let sizes: Vec<[f32; 3]> = boxes.iter().map(|[lo, hi]| [0, 1, 2].map(|k| hi[k] - lo[k])).collect();
    if let Some(i) = sizes.iter().position(|s| !s.iter().all(|v| v.is_finite())) {
        return Err(format!("{}: no meshes", glbs[i]));
    }

    // Tallest at the back, in rows that come out wider than deep.
    let mut order: Vec<usize> = (0..glbs.len()).collect();
    order.sort_by(|&a, &b| sizes[b][2].total_cmp(&sizes[a][2]));
    let gap = 0.25 * sizes.iter().map(|s| s[0].max(s[1])).sum::<f32>() / glbs.len() as f32;
    let area: f32 = sizes.iter().map(|s| (s[0] + gap) * (s[1] + gap)).sum();
    let row_width = (area * 2.2).sqrt().max(sizes.iter().map(|s| s[0]).fold(0.0, f32::max) + gap);
    let mut rows: Vec<Vec<usize>> = vec![Vec::new()];
    let mut x = 0.0;
    for i in order {
        if x > 0.0 && x + sizes[i][0] > row_width {
            rows.push(Vec::new());
            x = 0.0;
        }
        x += sizes[i][0] + gap;
        if let Some(row) = rows.last_mut() {
            row.push(i);
        }
    }
    let mut groups = Map::new();
    let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    let mut y = 0.0;
    for row in rows {
        let wide: f32 = row.iter().map(|&i| sizes[i][0] + gap).sum::<f32>() - gap;
        let deep = row.iter().map(|&i| sizes[i][1]).fold(0.0, f32::max);
        let mut x = -wide * 0.5;
        for i in row {
            let [min, max] = boxes[i];
            let loc = [x - min[0], y - deep * 0.5 - (min[1] + max[1]) * 0.5, -min[2]];
            for k in 0..3 {
                lo[k] = lo[k].min(min[k] + loc[k]);
                hi[k] = hi[k].max(max[k] + loc[k]);
            }
            groups.insert(format!("m{i}"), json!({ "loc": loc }));
            x += sizes[i][0] + gap;
        }
        y -= deep + gap;
    }

    // Far enough back for every corner of the whole set.
    let mid = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
    let from = crate::math::norm([0.45, -1.0, 0.55]);
    let right = crate::math::norm(crate::math::cross([-from[0], -from[1], -from[2]], [0.0, 0.0, 1.0]));
    let up = crate::math::cross(from, right);
    let half = 18.0 / 60.0;
    let (tan_x, tan_y) = if width >= height { (half, half * height as f32 / width as f32) } else { (half * width as f32 / height as f32, half) };
    let mut back = 1.0_f32;
    for c in 0..8 {
        let p = [0, 1, 2].map(|k| if c >> k & 1 == 1 { hi[k] } else { lo[k] } - mid[k]);
        let toward = crate::math::dot(p, from);
        back = back.max(toward + 1.08 * (crate::math::dot(p, right).abs() / tan_x).max(crate::math::dot(p, up).abs() / tan_y));
    }
    let shot = make(groups, [0, 1, 2].map(|k| mid[k] + from[k] * back), mid)?;

    let reach = f64::from(back) * 30.0;
    let mut ground = sculta_core::primitives::make_box(reach, reach, 0.02, 0);
    ground.translate(sculta_core::math::Vec3::new(f64::from(mid[0]), f64::from(mid[1]), -0.01));
    ground.add_material(sculta_core::mesh::Material { name: "lineup_ground".into(), color: [0.33, 0.35, 0.38, 1.0], roughness: 1.0, ..Default::default() });
    scene.add_mesh("lineup_ground", None, &ground);
    Ok((shot, scene, sizes))
}
