//! `sculta sprite`: a box on the ground, seen as a game sprite.

use sculta_cine::sprite::{render, Job};

fn alpha(path: &std::path::Path, x: u32, y: u32) -> u8 {
    image::open(path).expect("a PNG").to_rgba8().get_pixel(x, y)[3]
}

#[test]
fn a_box_gives_a_picture_a_mask_and_a_shadow() {
    let dir = std::env::temp_dir().join(format!("sculta-sprite-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder");
    let (picture, team, shadow) = (dir.join("box.png"), dir.join("box_t.png"), dir.join("box_s.png"));
    let job = serde_json::json!({
        "width": 96, "height": 96,
        "camera": {"px_per_unit": 32, "elevation": 45, "pixel_aspect": std::f32::consts::SQRT_2, "anchor": [40, 64]},
        "sun": {"dir": [1.0, -0.55, -1.25], "energy": 3.6, "color": [1.0, 0.94, 0.84], "angle": 4},
        "world": {"color": [0.62, 0.74, 0.95], "strength": 0.55},
        "samples": 16,
        "materials": {"team": {"base": [0.5, 0.5, 0.5], "team": true}},
        "objects": [{"material": "team", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1], "bevel": 0.02,
            "verts": [[-0.5,-0.5,0],[0.5,-0.5,0],[0.5,0.5,0],[-0.5,0.5,0],[-0.5,-0.5,1],[0.5,-0.5,1],[0.5,0.5,1],[-0.5,0.5,1]],
            // One face wound the wrong way round: the renderer puts it right.
            "faces": [[0,1,2,3],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]}],
        "picture": picture, "team": team, "shadow": shadow
    });
    let job: Job = serde_json::from_value(job).expect("a job");
    render(&job, 2).expect("renders");
    // The box covers the anchor and reaches up; a corner of the picture stays empty.
    assert_eq!(alpha(&picture, 40, 48), 255);
    assert_eq!(alpha(&picture, 2, 2), 0);
    assert_eq!(alpha(&team, 40, 48), 255);
    // The sun comes from the left, so the shadow falls to the right of the box.
    assert!(alpha(&shadow, 62, 58) > 60, "{}", alpha(&shadow, 62, 58));
    assert!(alpha(&shadow, 10, 58) < 20, "{}", alpha(&shadow, 10, 58));
    std::fs::remove_dir_all(dir).ok();
}

/// A cube as a job object: from `lo` to `lo + size`, its faces wound any way.
fn cube(material: &str, lo: [f32; 3], size: [f32; 3]) -> serde_json::Value {
    let v: Vec<[f32; 3]> = [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0], [0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]]
        .iter()
        .map(|c: &[u8; 3]| std::array::from_fn(|i| lo[i] + f32::from(c[i]) * size[i]))
        .collect();
    serde_json::json!({"material": material, "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1], "verts": v,
        "faces": [[0,1,2,3],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]})
}

fn job(dir: &std::path::Path, extra: serde_json::Value) -> Job {
    let mut job = serde_json::json!({
        "width": 96, "height": 96,
        "camera": {"px_per_unit": 32, "elevation": 45, "pixel_aspect": std::f32::consts::SQRT_2, "anchor": [40, 64]},
        "sun": {"dir": [1.0, -0.55, -1.25], "energy": 3.6, "color": [1.0, 0.94, 0.84], "angle": 4},
        "world": {"color": [0.62, 0.74, 0.95], "strength": 0.55},
        "samples": 8,
        "picture": dir.join("p.png"), "shadow": dir.join("s.png")
    });
    job.as_object_mut().expect("a map").extend(extra.as_object().expect("a map").clone());
    serde_json::from_value(job).expect("a job")
}

fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sculta-sprite-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder");
    dir
}

#[test]
fn material_nodes_of_worn_paint_render() {
    let dir = folder("nodes");
    let picture = dir.join("tile.png");
    image::RgbImage::from_pixel(4, 4, image::Rgb([200, 40, 40])).save(&picture).expect("a PNG");
    let nodes = serde_json::json!([
        {"op": "rest"}, {"op": "planar", "a": {"n": 0}},
        {"op": "brick", "vector": {"n": 1}, "scale": 1, "mortar": 0.01, "smooth": 0.2, "width": 0.3, "height": 0.2, "offset": 0.5},
        {"op": "occlusion", "distance": 0.1}, {"op": "rounded", "radius": 0.03},
        {"op": "normal"}, {"op": "position"}, {"op": "location"},
        {"op": "vector_math", "f": "dot_product", "a": {"n": 4}, "b": {"n": 5}},
        {"op": "math", "f": "multiply_add", "a": {"n": 8}, "b": 0.5, "c": {"n": 3}},
        {"op": "math", "f": "less_than", "a": {"n": 2}, "b": {"n": 9}},
        {"op": "image", "vector": {"n": 6}, "path": picture},
    ]);
    let job = job(&dir, serde_json::json!({
        "materials": {"m": {"base": {"n": 11}, "roughness": {"n": 10}, "nodes": nodes}},
        "objects": [cube("m", [-0.5, -0.5, 0.0], [1.0, 1.0, 1.0])],
    }));
    render(&job, 2).expect("renders");
    let pixel = image::open(dir.join("p.png")).expect("a PNG").to_rgba8().get_pixel(40, 48).0;
    assert!(pixel[0] > pixel[1] && pixel[3] == 255, "the picture's red shows: {pixel:?}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn holdout_catcher_and_border() {
    let dir = folder("sheets");
    let materials = serde_json::json!({"m": {"base": [0.5, 0.5, 0.5]}});
    // A holdout sheet at height 0.5 hides what is under it.
    let mut sheet = cube("m", [-1.0, -1.0, 0.5], [2.0, 2.0, 0.001]);
    sheet["holdout"] = true.into();
    sheet["shadow"] = false.into();
    let low = cube("m", [-0.5, -0.5, 0.0], [1.0, 1.0, 0.3]);
    render(&job(&dir, serde_json::json!({"materials": materials, "objects": [low, sheet]})), 2).expect("renders");
    assert_eq!(alpha(&dir.join("p.png"), 40, 60), 0);
    // A floor that catches: a box the camera does not see darkens it, and the floor beyond its edge stays empty.
    let mut floor = cube("m", [-0.6, -0.6, -0.01], [1.5, 1.2, 0.01]);
    floor["catcher"] = true.into();
    let mut post = cube("m", [-0.2, -0.2, 0.0], [0.4, 0.4, 0.8]);
    post["camera"] = false.into();
    render(&job(&dir, serde_json::json!({"materials": materials, "objects": [floor, post]})), 2).expect("renders");
    assert!(alpha(&dir.join("s.png"), 50, 62) > 60, "{}", alpha(&dir.join("s.png"), 50, 62));
    assert_eq!(alpha(&dir.join("s.png"), 90, 62), 0);
    // Only the border's pixels are drawn.
    let solid = cube("m", [-0.5, -0.5, 0.0], [1.0, 1.0, 1.0]);
    let border = serde_json::json!({"materials": materials, "objects": [solid], "border": [0, 0, 40, 96]});
    render(&job(&dir, border), 2).expect("renders");
    assert_eq!(alpha(&dir.join("p.png"), 36, 48), 255);
    assert_eq!(alpha(&dir.join("p.png"), 44, 48), 0);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn an_unknown_math_operation_is_refused() {
    let dir = folder("unknown");
    let job = job(&dir, serde_json::json!({
        "materials": {"m": {"base": {"n": 0}, "nodes": [{"op": "math", "f": "modulo", "a": 1, "b": 2}]}},
        "objects": [cube("m", [0.0; 3], [1.0; 3])],
    }));
    assert!(render(&job, 1).is_err_and(|e| e.contains("modulo")));
    std::fs::remove_dir_all(dir).ok();
}
