//! The opt-in low-poly look (`"style": "lowpoly"` or `--lowpoly`): warm sun, cool shadows, soft
//! contact shading and a little glow. It only fills in what the shot file leaves out, so any light
//! or `post` setting in the file wins.

use crate::shot::Shot;
use serde::Deserialize;
use serde_json::{json, Map, Value};

/// The `lowpoly` object of a shot file.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Lowpoly {
    pub mood: Mood,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    /// Bright, for a game by day.
    #[default]
    Day,
    /// Low orange sun and violet shade.
    Dusk,
    /// Plain grey stage, to judge and compare models.
    Clay,
}

/// The world, lights and finish of a mood.
pub(crate) fn preset(mood: Mood) -> Value {
    let sun = |dir: [f32; 3], energy: f32, color: [f32; 3], shadow: bool| json!({"type": "sun", "dir": dir, "energy": energy, "color": color, "shadow": shadow});
    let (world, lights, post) = match mood {
        Mood::Day => (
            json!({"color": [0.62, 0.80, 0.95], "ambient": [0.20, 0.25, 0.44]}),
            json!([sun([-0.62, 0.80, -0.72], 4.7, [1.0, 0.87, 0.68], true), sun([0.8, 0.3, -0.35], 0.5, [0.60, 0.72, 1.0], false)]),
            json!({"bloom": {"strength": 0.15, "threshold": 1.1}, "grade": {"shadows": [0.95, 0.96, 1.08], "highlights": [1.04, 1.0, 0.95], "saturation": 1.05}}),
        ),
        Mood::Dusk => (
            json!({"color": [0.52, 0.42, 0.62], "ambient": [0.09, 0.08, 0.26]}),
            json!([sun([-0.85, 0.5, -0.42], 4.2, [1.0, 0.62, 0.36], true), sun([0.8, 0.3, -0.4], 0.5, [0.52, 0.55, 1.0], false)]),
            json!({"bloom": {"strength": 0.35, "threshold": 0.9}, "grade": {"shadows": [0.95, 0.93, 1.12], "highlights": [1.07, 1.0, 0.92], "saturation": 1.05}, "vignette": 0.2}),
        ),
        Mood::Clay => (
            json!({"color": [0.30, 0.32, 0.35], "ambient": [0.25, 0.28, 0.40]}),
            json!([sun([-0.7, 0.62, -0.85], 3.3, [1.0, 0.92, 0.80], true), sun([0.8, 0.3, -0.4], 0.45, [0.68, 0.76, 1.0], false)]),
            json!({}),
        ),
    };
    json!({"world": world, "lights": lights, "post": post, "ao": {"radius": 0.45, "strength": 1.1}, "samples": 12})
}

/// Parse a shot with the look's settings under its own.
pub fn parse(text: &str) -> Result<Shot, String> {
    let mut file: Map<String, Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let set: Lowpoly = match file.get("lowpoly") {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("lowpoly: {e}"))?,
        None => Lowpoly::default(),
    };
    if let Value::Object(usual) = preset(set.mood) {
        for (key, value) in usual {
            match file.get_mut(&key) {
                None => {
                    file.insert(key, value);
                }
                Some(Value::Object(mine)) if key == "post" || key == "ao" => {
                    if let Value::Object(usual) = value {
                        for (k, v) in usual {
                            mine.entry(k).or_insert(v);
                        }
                    }
                }
                Some(_) => {}
            }
        }
    }
    file.insert("style".into(), json!("lowpoly"));
    let mut shot: Shot = serde_json::from_value(Value::Object(file)).map_err(|e| e.to_string())?;
    shot.stylized = true;
    Ok(shot)
}
