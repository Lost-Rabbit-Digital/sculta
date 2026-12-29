//! `terrain()` height field ground, its shaping ops and `ground_z()` (#115).

use sculta_core::math::Vec3;
use sculta_core::{MeshInvariants, PolyMesh, Scene};
use sculta_lang::{eval_script, Dialect};

fn eval(script: &str) -> Scene {
    let mut s = Scene::new();
    s.strict_manifold = true;
    let obs = eval_script(&mut s, Dialect::Pipe, script)
        .unwrap_or_else(|e| panic!("script failed:\n{script}\nerr: {e}"));
    assert!(obs.ok, "expected ok observation, got: {}", obs.text);
    s
}

fn eval_err(script: &str) -> String {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, script).expect_err("script should fail")
}

fn part<'a>(s: &'a Scene, name: &str) -> &'a PolyMesh {
    s.get_part(name).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Height of the mesh surface under (x, y), found by casting a ray down every triangle, without
/// using tags or `ground_z`.
fn ray_down(m: &PolyMesh, x: f64, y: f64) -> f64 {
    let mut best = f64::NEG_INFINITY;
    let origin = Vec3::new(x, y, 1000.0);
    let dir = Vec3::new(0.0, 0.0, -1.0);
    for f in &m.faces {
        for k in 1..f.verts.len() - 1 {
            let (a, b, c) = (m.verts[f.verts[0]], m.verts[f.verts[k]], m.verts[f.verts[k + 1]]);
            let (e1, e2) = (b - a, c - a);
            let p = dir.cross(e2);
            let det = e1.dot(p);
            if det.abs() < 1e-12 {
                continue;
            }
            let t = origin - a;
            let u = t.dot(p) / det;
            let q = t.cross(e1);
            let v = dir.dot(q) / det;
            if u >= -1e-9 && v >= -1e-9 && u + v <= 1.0 + 1e-9 {
                best = best.max(1000.0 - e2.dot(q) / det);
            }
        }
    }
    best
}

fn assert_closed(m: &PolyMesh) {
    let inv = MeshInvariants::compute(m);
    assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0);
    assert_eq!(inv.genus, 0);
}

const HILLS: &str = "g = terrain(size=(40, 60), cells=(40, 60), noise=[(0.08, 3), (0.3, 0.4)], seed=4)";

#[test]
fn terrain_is_a_closed_grid_with_metre_uvs() {
    let s = eval(HILLS);
    let m = part(&s, "g");
    assert_closed(m);
    let ground: Vec<_> = m.faces.iter().filter(|f| f.has_tag("ground")).collect();
    assert_eq!(ground.len(), 40 * 60 * 2);
    // Walls (one quad per rim edge) and a fanned base.
    assert_eq!(m.faces.len(), ground.len() + 2 * 2 * (40 + 60));
    for f in &ground {
        for (uv, &v) in f.uvs.iter().zip(&f.verts) {
            assert!((f64::from(uv[0]) - (m.verts[v].x + 20.0)).abs() < 1e-5);
            assert!((f64::from(uv[1]) - (m.verts[v].y + 30.0)).abs() < 1e-5);
        }
    }
    let mm = eval("units(\"mm\")\ng = terrain(size=(4000, 4000), cells=(2, 2))");
    let u = part(&mm, "g").faces.iter().flat_map(|f| &f.uvs).map(|uv| uv[0]).fold(0.0f32, f32::max);
    let v = part(&mm, "g").faces.iter().filter(|f| f.has_tag("ground")).flat_map(|f| &f.uvs);
    assert!((v.map(|uv| uv[0]).fold(0.0f32, f32::max) - 4.0).abs() < 1e-5, "4000 mm is 4 m, got {u}");
}

#[test]
fn terrain_seed_decides_the_heights() {
    let verts = |script: &str| {
        let s = eval(script);
        part(&s, "g").verts.iter().map(|v| v.z.to_bits()).collect::<Vec<_>>()
    };
    assert_eq!(verts(HILLS), verts(HILLS));
    assert_ne!(verts(HILLS), verts(&HILLS.replace("seed=4", "seed=5")));
    assert_ne!(verts(HILLS), verts(&HILLS.replace("seed=4", "seed=4, ridged=true")));
}

#[test]
fn flatten_levels_the_whole_strip_and_keeps_the_solid_closed() {
    let script = format!("{HILLS}\n  | flatten(path=[(-9, -25), (3, 0), (-2, 22)], width=3, z=-6)");
    let s = eval(&script);
    let m = part(&s, "g");
    assert_closed(m);
    let path = [(-9.0, -25.0), (3.0, 0.0), (-2.0, 22.0)];
    let mut worst = 0.0f64;
    for seg in path.windows(2) {
        let ((ax, ay), (bx, by)): ((f64, f64), (f64, f64)) = (seg[0], seg[1]);
        let len = (bx - ax).hypot(by - ay);
        for i in 0..=100 {
            for off in [-1.5, -0.7, 0.0, 0.7, 1.5] {
                let t = f64::from(i) / 100.0;
                let x = ax + (bx - ax) * t - (by - ay) / len * off;
                let y = ay + (by - ay) * t + (bx - ax) / len * off;
                worst = worst.max((ray_down(m, x, y) + 6.0).abs());
            }
        }
    }
    assert!(worst < 1e-9, "flatness error {worst}");
}

#[test]
fn raise_and_dig_move_the_ground_and_the_base_follows() {
    let flat = "g = terrain(size=(20, 20), cells=(20, 20), skirt=0.5)";
    let s = eval(&format!("{flat} | raise(at=(0, 0), radius=5, height=2)"));
    assert!((ray_down(part(&s, "g"), 0.0, 0.0) - 2.0).abs() < 1e-12);
    assert!(ray_down(part(&s, "g"), 8.0, 0.0).abs() < 1e-12);
    let s = eval(&format!("{flat} | dig(at=(2, 0), radius=4, depth=3)"));
    let m = part(&s, "g");
    assert_closed(m);
    assert!((ray_down(m, 2.0, 0.0) + 3.0).abs() < 1e-12);
    // The hole is deeper than the skirt, so the base moves down and stays 0.5 under it.
    assert!((m.aabb().min.z + 3.5).abs() < 1e-12, "{:?}", m.aabb());
}

#[test]
fn ground_z_matches_the_mesh_surface() {
    let script = format!("{HILLS}\n  | dig(at=(3, 4), radius=6, depth=2)\n  | move(1, 2, 3)");
    let mut lines = script;
    let spots: Vec<(f64, f64)> = (0..60)
        .map(|i| (-18.0 + f64::from(i) * 0.61, -27.0 + f64::from(i * 17 % 60) * 0.93))
        .collect();
    for (i, (x, y)) in spots.iter().enumerate() {
        lines.push_str(&format!("\np{i} = box(0.1, 0.1, 0.1, at=({x}, {y}, ground_z(g, {x}, {y})))"));
    }
    let s = eval(&lines);
    let m = part(&s, "g");
    for (i, &(x, y)) in spots.iter().enumerate() {
        let z = part(&s, &format!("p{i}")).aabb().center().z;
        assert!((z - ray_down(m, x, y)).abs() < 1e-9, "({x}, {y}): {z} vs {}", ray_down(m, x, y));
    }
    assert!(eval_err(&format!("{HILLS}\nz = ground_z(g, 500, 0)")).contains("not over"));
}

#[test]
fn ground_color_follows_slope_and_reaches_the_glb() {
    let s = eval(
        "g = terrain(size=(20, 20), cells=(40, 40), skirt=1) | raise(at=(0, 0), radius=5, height=6)\n  | ground_color(low=(0, 1, 0), high=(0, 1, 0), steep=(1, 0, 0), slope=(20, 30))",
    );
    let m = part(&s, "g");
    let colour_at = |x: f64, y: f64| {
        m.faces
            .iter()
            .filter(|f| f.has_tag("ground"))
            .flat_map(|f| f.verts.iter().zip(&f.colors))
            .find(|(&v, _)| (m.verts[v].x - x).abs() < 1e-9 && (m.verts[v].y - y).abs() < 1e-9)
            .map(|(_, c)| [c[0], c[1], c[2]])
    };
    assert_eq!(colour_at(8.0, 8.0), Some([0.0, 1.0, 0.0]), "level ground");
    assert_eq!(colour_at(2.5, 0.0), Some([1.0, 0.0, 0.0]), "side of the mound");
    assert!(m.faces.iter().all(|f| f.colors.len() == f.verts.len()));
    let glb = sculta_core::export::write_glb_bytes(m, true).expect("glb");
    assert!(glb.windows(7).any(|w| w == b"COLOR_0"));
}

#[test]
fn terrain_arguments_are_checked() {
    assert!(eval_err("g = terrain()").contains("size="));
    assert!(eval_err("g = terrain(size=(0, 4))").contains("size"));
    assert!(eval_err("g = terrain(size=(4, 4), cells=(1000, 1000))").contains("250000"));
    assert!(eval_err("g = terrain(size=(4, 4), cells=(2.5, 4))").contains("cells x"));
    assert!(eval_err("g = terrain(size=(4, 4), noise=[0.1, 2])").contains("pair"));
    assert!(eval_err("g = terrain(size=(4, 4), skirt=-1)").contains("skirt"));
    assert!(eval_err("g = box(1, 1, 1) | flatten(path=[(0, 0)], width=1, z=0)").contains("ground"));
    assert!(eval_err("g = terrain(size=(4, 4)) | dig(at=(0, 0), radius=0, depth=1)").contains("radius"));
    assert!(sculta_lang::spec_topic("terrain").expect("topic").contains("ground_z"));
}

/// A folder of height maps for one test, removed when it ends.
struct Maps(std::path::PathBuf);

impl Maps {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sculta-terrain-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Maps(dir)
    }

    /// Path of `file` in the folder, as it is written inside a script string.
    fn path(&self, file: &str) -> String {
        self.0.join(file).to_string_lossy().replace('\\', "/")
    }

    fn png16(&self, file: &str, w: u32, h: u32, value: impl Fn(u32, u32) -> u16) -> String {
        let img = image::ImageBuffer::from_fn(w, h, |x, y| image::Luma([value(x, y)]));
        let path = self.path(file);
        img.save(&path).expect("save png");
        path
    }
}

impl Drop for Maps {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_height_map_gives_the_ground_its_shape() {
    let maps = Maps::new("shape");
    // Rises to the right (+X) and towards the top of the image (+Y).
    let ramp = maps.png16("ramp.png", 5, 5, |x, y| (x * 8000 + (4 - y) * 4000) as u16);
    let s = eval(&format!(
        "g = terrain(size=(20, 40), cells=(13, 17), heightmap=\"{ramp}\", heights=(-2, {}))",
        -2.0 + 65535.0 / 1000.0
    ));
    let g = part(&s, "g");
    assert_closed(g);
    for (x, y) in [(-10.0, -20.0), (10.0, -20.0), (-10.0, 20.0), (10.0, 20.0), (1.3, -7.7), (-6.1, 15.2)] {
        let want = -2.0 + 32.0 * (x + 10.0) / 20.0 + 16.0 * (y + 20.0) / 40.0;
        // A linear ramp stays a plane, up to its borders.
        assert!((ray_down(g, x, y) - want).abs() < 1e-6, "({x}, {y}): {} != {want}", ray_down(g, x, y));
    }
}

#[test]
fn a_height_map_keeps_16_bits_and_takes_noise_on_top() {
    let maps = Maps::new("bits");
    // One step of 65535: lost if the image were cut down to 8 bits.
    let step = maps.png16("step.png", 2, 1, |x, _| 30000 + x as u16);
    let call = format!("terrain(size=(10, 10), cells=(4, 4), heightmap=\"{step}\", heights=(0, 65535)");
    let s = eval(&format!("g = {call})"));
    let g = part(&s, "g");
    assert!((ray_down(g, -5.0, 0.0) - 30000.0).abs() < 1e-6 && (ray_down(g, 5.0, 0.0) - 30001.0).abs() < 1e-6);

    let flat = maps.png16("flat.png", 3, 3, |_, _| 0);
    let noise = "terrain(size=(10, 10), cells=(8, 8), noise=[(0.3, 2)], seed=5";
    let s = eval(&format!("a = {noise})\nb = {noise}, heightmap=\"{flat}\", heights=(3, 9))"));
    let (a, b) = (part(&s, "a"), part(&s, "b"));
    for (p, q) in a.verts.iter().zip(&b.verts).take(81) {
        assert!((q.z - p.z - 3.0).abs() < 1e-9);
    }
}

#[test]
fn height_maps_read_8_bit_colour_and_jpeg() {
    let maps = Maps::new("formats");
    let rgb = image::RgbImage::from_pixel(8, 8, image::Rgb([51, 51, 51]));
    for file in ["grey.png", "grey.jpg"] {
        let path = maps.path(file);
        rgb.save(&path).expect("save");
        let s = eval(&format!("g = terrain(size=(4, 4), cells=(2, 2), heightmap=\"{path}\", heights=(0, 10))"));
        let z = ray_down(part(&s, "g"), 0.3, 0.3);
        assert!((z - 2.0).abs() < 0.05, "{file}: {z}");
    }
}

fn map_err(path: &str) -> String {
    eval_err(&format!("g = terrain(size=(4, 4), heightmap=\"{path}\", heights=(0, 1))"))
}

/// The CRC that closes a PNG chunk.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, &b| {
        (0..8).fold(crc ^ u32::from(b), |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg()))
    })
}

#[test]
fn bad_height_maps_are_refused() {
    let maps = Maps::new("bad");
    let good = maps.png16("good.png", 64, 64, |x, y| (x * y) as u16);
    let bytes = std::fs::read(&good).expect("read");
    let write = |file: &str, data: &[u8]| {
        std::fs::write(maps.path(file), data).expect("write");
        maps.path(file)
    };

    assert!(map_err(&maps.path("missing.png")).contains("cannot read"));
    assert!(map_err(&write("text.png", b"not an image")).contains("PNG or JPEG"));
    assert!(map_err(&write("empty.png", b"")).contains("heightmap"));
    assert!(map_err(&write("cut.png", &bytes[..bytes.len() / 2])).contains("heightmap"));
    assert!(map_err(&maps.path("")).contains("not a file"));

    // A header that claims a huge image is refused before any pixel memory is taken.
    let mut huge = bytes;
    huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
    huge[20..24].copy_from_slice(&100_000u32.to_be_bytes());
    let crc = crc32(&huge[12..29]);
    huge[29..33].copy_from_slice(&crc.to_be_bytes());
    let err = map_err(&write("huge.png", &huge));
    assert!(err.contains("limit is 8192"), "{err}");

    let big = std::fs::File::create(maps.path("big.png")).expect("create");
    big.set_len(65 << 20).expect("grow");
    assert!(map_err(&maps.path("big.png")).contains("byte limit"));

    assert!(eval_err(&format!("g = terrain(size=(4, 4), heightmap=\"{good}\")")).contains("go together"));
    assert!(eval_err("g = terrain(size=(4, 4), heights=(0, 1))").contains("go together"));
    assert!(eval_err(&format!("g = terrain(size=(4, 4), heightmap=\"{good}\", heights=3)")).contains("pair"));
}

#[test]
fn height_maps_follow_the_access_rules_of_load() {
    let maps = Maps::new("rules");
    let inside = maps.png16("in.png", 4, 4, |_, _| 100);
    let script = |p: &str| format!("g = terrain(size=(4, 4), heightmap=\"{p}\", heights=(0, 1))");
    let run = |s: &mut Scene, p: &str| eval_script(s, Dialect::Pipe, &script(p));

    let mut sandbox = Scene::new();
    sandbox.allow_fs_import = false;
    let err = run(&mut sandbox, &inside).expect_err("no file access");
    assert!(err.contains("sandboxed"), "{err}");
    sandbox.insert_asset("map.png", std::fs::read(&inside).expect("read"));
    assert!(run(&mut sandbox, "map.png").expect("attached asset").ok);

    let other = Maps::new("rules-root");
    let mut rooted = Scene::new();
    rooted.fs_import_root = Some(other.0.clone());
    let err = run(&mut rooted, &inside).expect_err("outside the root");
    assert!(err.contains("--root") || err.contains("escapes"), "{err}");
    rooted.fs_import_root = Some(maps.0.clone());
    assert!(run(&mut rooted, &inside).expect("inside the root").ok);
}

/// Plan-view area of each ground triangle, twice over and signed: positive faces up.
fn ground_areas(m: &PolyMesh) -> Vec<f64> {
    m.faces
        .iter()
        .filter(|f| f.has_tag("ground"))
        .map(|f| {
            let [a, b, c] = [m.verts[f.verts[0]], m.verts[f.verts[1]], m.verts[f.verts[2]]];
            (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y)
        })
        .collect()
}

#[test]
fn an_anchor_moves_cells_towards_a_point() {
    let base = "terrain(size=(100, 60), cells=(50, 30), noise=[(0.1, 2)], seed=2";
    let s = eval(&format!(
        "u = {base})\na = {base}, anchor=(20, -10), reach=5)\noff = {base}, anchor=(-200, 90))"
    ));
    for name in ["a", "off"] {
        let (u, a) = (part(&s, "u"), part(&s, name));
        assert_eq!((a.verts.len(), a.faces.len()), (u.verts.len(), u.faces.len()));
        assert_closed(a);
        let (bb, want) = (a.aabb(), u.aabb());
        assert_eq!((bb.min.x, bb.max.x, bb.min.y, bb.max.y), (want.min.x, want.max.x, want.min.y, want.max.y));
        let areas = ground_areas(a);
        assert!(areas.iter().all(|&s| s > 1e-6), "a flat or flipped triangle");
        assert!((areas.iter().sum::<f64>() - 2.0 * 6000.0).abs() < 1e-6);
        for f in a.faces.iter().filter(|f| f.has_tag("ground")) {
            for (uv, &v) in f.uvs.iter().zip(&f.verts) {
                let p = a.verts[v];
                assert!((f64::from(uv[0]) - (p.x + 50.0)).abs() < 1e-4 && (f64::from(uv[1]) - (p.y + 30.0)).abs() < 1e-4);
            }
        }
    }
    // Widths of the first row of cells, against their distance from the anchor.
    let a = part(&s, "a");
    let widths: Vec<(f64, f64)> = (0..50)
        .map(|i| (0.5 * (a.verts[i].x + a.verts[i + 1].x), a.verts[i + 1].x - a.verts[i].x))
        .collect();
    let width_at = |x: f64| widths.iter().min_by(|a, b| (a.0 - x).abs().total_cmp(&(b.0 - x).abs())).expect("row").1;
    let near = width_at(20.0);
    assert!(near < 1.0, "finer than the uniform 2: {near}");
    assert!(width_at(-50.0) > 6.0 * near);
    // Twice as wide `reach` away.
    assert!((width_at(15.0) / near - 2.0).abs() < 0.3, "{}", width_at(15.0) / near);
}

#[test]
fn ground_ops_work_on_an_anchored_grid() {
    let s = eval(
        "g = terrain(size=(120, 120), cells=(60, 60), noise=[(0.05, 5)], seed=4, anchor=(0, 0), reach=6)\n\
         p = flatten(g, path=[(-10, 0), (10, 0)], width=3, z=1, falloff=2)\n\
         r = raise(p, at=(0, 12), radius=5, height=4)\n\
         d = dig(r, at=(0, -12), radius=5, depth=4)\n\
         c = ground_color(d)\n\
         a = ground_z(p, 0, 0)\nb = ground_z(d, 0, 12)\nq = box(a, abs(b), 1)",
    );
    let (g, p, c) = (part(&s, "g"), part(&s, "p"), part(&s, "c"));
    assert_closed(c);
    assert!((part(&s, "q").aabb().max.x - 0.5).abs() < 1e-9, "ground_z on the path");
    assert!((ray_down(c, 0.0, 12.0) - ray_down(p, 0.0, 12.0) - 4.0).abs() < 0.3);
    assert!((ray_down(p, 0.0, -12.0) - ray_down(c, 0.0, -12.0) - 4.0).abs() < 0.3);
    for i in 0..=80 {
        for y in [-1.5, 0.0, 1.5] {
            let x = -10.0 + 0.25 * f64::from(i);
            assert!((ray_down(p, x, y) - 1.0).abs() < 1e-9, "({x}, {y})");
        }
    }
    // The far cells are many times wider than the near ones; they must not widen the level strip.
    assert!(ray_down(p, 0.0, 8.0) == ray_down(g, 0.0, 8.0), "levelled too far from the path");
    assert!(c.faces.iter().all(|f| f.colors.len() == f.verts.len()));
}

#[test]
fn anchor_arguments_are_checked() {
    let err = |args: &str| eval_err(&format!("g = terrain(size=(40, 40), {args})"));
    assert!(err("reach=3").contains("needs anchor"));
    assert!(err("anchor=(0, 0), reach=0").contains("reach > 0"));
    assert!(err("anchor=(0, 0), reach=-2").contains("reach > 0"));
    assert!(err("anchor=3").contains("pair"));
    assert!(err("anchor=(0, 0), reach=0.000000001").contains("collapse"));
    assert!(err("anchor=(100000000000000000000, 0), reach=1").contains("collapse"));
}

impl Maps {
    fn save(&self, file: &str, data: &[u8]) -> String {
        std::fs::write(self.path(file), data).expect("write");
        self.path(file)
    }
}

/// Eight by six points 2.5 m apart far from the origin, a slope of 1 in 5 along X and 1 in 10 along Y.
fn slope(i: usize, j: usize) -> [f64; 3] {
    [430_000.0 + 2.5 * i as f64, 5_100_000.0 + 2.5 * j as f64, -30.0 + 0.5 * i as f64 + 0.25 * j as f64]
}

/// The scene and what it says, for ground without a base.
fn open(script: &str) -> (Scene, String) {
    let mut s = Scene::new();
    let obs = eval_script(&mut s, Dialect::Pipe, script).unwrap_or_else(|e| panic!("{script}\n{e}"));
    (s, obs.text)
}

fn assert_slope(s: &Scene, k: f64) {
    let bb = s.get_part("g").expect("g").aabb();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3 * k;
    assert!(near(bb.max.x, 8.75 * k) && near(bb.max.y, 6.25 * k), "{bb:?}");
    assert!(near(bb.min.z, -30.0 * k) && near(bb.max.z, -25.25 * k), "{bb:?}");
    let g = s.get_part("g").expect("g");
    assert_eq!(g.verts.len(), 48, "a corner for every point");
    for v in &g.verts {
        let z = -30.0 + 0.2 * (v.x / k + 8.75) + 0.1 * (v.y / k + 6.25);
        assert!(near(v.z, z * k), "{v:?} should be at {z}");
    }
}

#[test]
fn a_survey_of_points_keeps_its_size_and_heights() {
    let maps = Maps::new("xyz");
    let line = |(i, j): (usize, usize)| { let [x, y, z] = slope(i, j); format!("{x:.2};{y:.2};{z:.3}\n") };
    // From the last point to the first, with one missing.
    let all = || (0..48).rev().map(|n| (n % 8, n / 8));
    let text: String = std::iter::once("Easting;Northing;Depth\n".to_string()).chain(all().map(line)).collect();
    let path = maps.save("slope.xyz", text.as_bytes());
    assert_slope(&open(&format!("g = terrain(heightmap=\"{path}\", skirt=0)")).0, 1.0);
    assert_slope(&open(&format!("units(\"mm\")\ng = terrain(heightmap=\"{path}\", skirt=0)")).0, 1000.0);
    let gap: String = all().filter(|&p| p != (3, 2)).map(line).collect();
    let path = maps.save("gap.xyz", gap.as_bytes());
    let (s, said) = open(&format!("g = terrain(heightmap=\"{path}\", skirt=0)"));
    assert_slope(&s, 1.0);
    assert!(said.contains("no height at 1 of its 48 points"), "{said}");
    let (s, _) = open(&format!("g = terrain(size=(4, 4), cells=(2, 2), heightmap=\"{path}\", heights=(0, 1), skirt=0)"));
    assert!((s.get_part("g").expect("g").aabb().max.z - 1.0).abs() < 1e-6, "heights= and size= win");
}

#[test]
fn a_survey_with_absurd_spacing_is_refused_not_a_panic() {
    let maps = Maps::new("spread");
    let path = maps.save("spread.xyz", "0 0 1\n1e-320 1 1\n2e-320 0 1\n3e-320 1 1\n1e300 0 1\n".as_bytes());
    let err = eval_err(&format!("g = terrain(heightmap=\"{path}\", skirt=0)"));
    assert!(err.contains("too far apart"), "{err}");
}

#[test]
fn a_wide_even_survey_still_reports_the_size_limit() {
    let maps = Maps::new("wide");
    let wide: String = (0..9000).flat_map(|i| [format!("{i} 0 1\n"), format!("{i} 1 1\n")]).collect();
    let path = maps.save("wide.xyz", wide.as_bytes());
    let err = eval_err(&format!("g = terrain(heightmap=\"{path}\", skirt=0)"));
    assert!(err.contains("the limit is"), "{err}");
}

#[test]
fn text_that_is_no_grid_is_explained() {
    let maps = Maps::new("text");
    let scattered: String = (0..200).map(|i| { let a = f64::from(i) * 2.4; format!("{:.3} {:.3} 1\n", a.cos() * f64::from(i), a.sin() * f64::from(i)) }).collect();
    for (name, text, want) in [
        ("words.txt", "hello\nthere\n".to_string(), "lines of `x y z`"),
        ("scattered.xyz", scattered, "grid the survey first"),
        ("row.xyz", "0 0 1\n1 0 1\n2 0 1\n".to_string(), "same y"),
        ("broken.xyz", "0 0 1\n1 0 1\n0 1\n".to_string(), "line 3"),
    ] {
        let path = maps.save(name, text.as_bytes());
        let e = eval_err(&format!("g = terrain(heightmap=\"{path}\")"));
        assert!(e.contains(want), "{name}: {e}");
    }
}

/// The slope as a GeoTIFF, with these geographic keys and one point set to the no-data value.
fn geotiff(maps: &Maps, name: &str, keys: &[u16], scale: f64) -> String {
    use tiff::{encoder::{colortype::Gray32Float, TiffEncoder}, tags::Tag};
    let mut out = std::io::Cursor::new(Vec::new());
    let mut z: Vec<f32> = (0..48).map(|n| slope(n % 8, 5 - n / 8)[2] as f32).collect();
    z[19] = -99999.0;
    {
        let mut file = TiffEncoder::new(&mut out).expect("tiff");
        let mut image = file.new_image::<Gray32Float>(8, 6).expect("image");
        let e = image.encoder();
        e.write_tag(Tag::ModelPixelScaleTag, &[scale, scale, 0.0][..]).expect("scale");
        e.write_tag(Tag::GeoKeyDirectoryTag, keys).expect("keys");
        e.write_tag(Tag::GdalNodata, "-99999").expect("no data");
        image.write_data(&z).expect("data");
    }
    maps.save(name, &out.into_inner())
}

#[test]
fn a_geotiff_keeps_its_size_and_heights() {
    let maps = Maps::new("tiff");
    let path = geotiff(&maps, "slope.tif", &[1, 1, 0, 1, 1024, 0, 1, 1], 2.5);
    let (s, said) = open(&format!("g = terrain(heightmap=\"{path}\", skirt=0)"));
    assert_slope(&s, 1.0);
    assert!(said.contains("no height at 1 of"), "{said}");
    let feet = geotiff(&maps, "feet.tif", &[1, 1, 0, 3, 1024, 0, 1, 1, 3076, 0, 1, 9002, 4099, 0, 1, 9002], 2.5);
    assert_slope(&open(&format!("g = terrain(heightmap=\"{feet}\", skirt=0)")).0, 0.3048);
    let degrees = geotiff(&maps, "degrees.tif", &[1, 1, 0, 1, 1024, 0, 1, 2], 0.001);
    assert!(eval_err(&format!("g = terrain(heightmap=\"{degrees}\")")).contains("give size="));
    eval(&format!("g = terrain(size=(100, 80), heightmap=\"{degrees}\")"));
}
