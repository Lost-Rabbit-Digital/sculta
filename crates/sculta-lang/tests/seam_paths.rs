//! UV seams along picked edges: `unwrap(seams=[[(x, y, z), ...]])`.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::math::Vec3;
use sculta_core::PolyMesh;
use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

/// A capped tube of radius 0.3 standing on z=0, with nine rings and a column of vertices at +Y.
const LEG: &str = "a = tube([(0,0,0),(0,0,0.25),(0,0,0.5),(0,0,0.75),(0,0,1),(0,0,1.25),(0,0,1.5),(0,0,1.75),(0,0,2)], r=0.3, segs=24)";
const CAPS: &str = "islands=[\"cap_start\", \"cap_end\"]";

fn eval(script: &str) -> Result<(Scene, Vec<String>), String> {
    let mut scene = Scene::new();
    let report = eval_script_typed(&mut scene, Dialect::Pipe, script).map_err(|e| e.to_string())?;
    Ok((scene, format!("{report:?}").split("\", \"").map(String::from).collect()))
}

fn part(script: &str) -> PolyMesh {
    eval(script).unwrap().0.get_part("a").unwrap().as_ref().clone()
}

/// Number of UV islands: faces joined where an edge has the same UVs on both sides.
fn charts(mesh: &PolyMesh) -> usize {
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            i = p[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    let mut seen = std::collections::BTreeMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        let n = face.verts.len();
        for k in 0..n {
            let key = |k: usize| (face.verts[k], face.uvs[k].map(f32::to_bits));
            let (a, b) = (key(k), key((k + 1) % n));
            if let Some(&g) = seen.get(&(a.min(b), a.max(b))) {
                let (x, y) = (root(&mut parent, f), root(&mut parent, g));
                parent[x] = y;
            } else {
                seen.insert((a.min(b), a.max(b)), f);
            }
        }
    }
    (0..mesh.faces.len()).filter(|&f| root(&mut parent, f) == f).count()
}

/// Edges whose two faces give them different UVs, as vertex pairs.
fn open_edges(mesh: &PolyMesh) -> std::collections::BTreeSet<(usize, usize)> {
    let mut seen = std::collections::BTreeMap::new();
    let mut open = std::collections::BTreeSet::new();
    for face in &mesh.faces {
        let n = face.verts.len();
        for k in 0..n {
            let (mut a, mut b) = ((face.verts[k], face.uvs[k]), (face.verts[(k + 1) % n], face.uvs[(k + 1) % n]));
            if a.0 > b.0 {
                std::mem::swap(&mut a, &mut b);
            }
            if seen.insert((a.0, b.0), (a.1, b.1)).is_some_and(|other| other != (a.1, b.1)) {
                open.insert((a.0, b.0));
            }
        }
    }
    open
}

/// Spread of UV length over 3D length across all edges: 0 when the layout is a true unrolling.
fn length_spread(mesh: &PolyMesh) -> f64 {
    let mut ratios = Vec::new();
    for face in &mesh.faces {
        let n = face.verts.len();
        for k in 0..n {
            let j = (k + 1) % n;
            let (u, v) = (face.uvs[k], face.uvs[j]);
            let flat = f64::from(u[0] - v[0]).hypot(f64::from(u[1] - v[1]));
            ratios.push(flat / (mesh.verts[face.verts[k]] - mesh.verts[face.verts[j]]).len());
        }
    }
    let mean = ratios.iter().sum::<f64>() / ratios.len() as f64;
    (ratios.iter().map(|r| (r / mean - 1.0).powi(2)).sum::<f64>() / ratios.len() as f64).sqrt()
}

/// No UV triangle is flipped, and no two cover the same area.
fn assert_clean(mesh: &PolyMesh) {
    let mut tris = Vec::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        for c in mesh.triangulate_face_corners(f) {
            let t = c.map(|c| face.uvs[c].map(f64::from));
            let area = (t[1][0] - t[0][0]) * (t[2][1] - t[0][1]) - (t[2][0] - t[0][0]) * (t[1][1] - t[0][1]);
            assert!(area > -1e-10, "flipped triangle on face {f}");
            if area > 1e-10 {
                tris.push((f, t));
            }
        }
    }
    // Two triangles are apart if some edge of one has the other wholly on its far side.
    let apart = |a: &[[f64; 2]; 3], b: &[[f64; 2]; 3]| {
        (0..3).any(|i| {
            let (p, q) = (a[i], a[(i + 1) % 3]);
            let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
            let len = dx.hypot(dy).max(1e-12);
            b.iter().all(|r| (dx * (r[1] - p[1]) - dy * (r[0] - p[0])) / len < 1e-4)
        })
    };
    for (i, (f, a)) in tris.iter().enumerate() {
        for (g, b) in &tris[i + 1..] {
            assert!(f == g || apart(a, b) || apart(b, a), "faces {f} and {g} overlap in UV");
        }
    }
}

#[test]
fn a_path_up_the_back_unrolls_a_tube_flat() {
    let before = part(&format!("{LEG} | unwrap({CAPS})"));
    let after = part(&format!("{LEG} | unwrap({CAPS}, seams=[[(0, 0.3, 0), (0, 0.3, 2)]])"));
    // Without the seam the side cannot be flattened and falls apart.
    assert!(charts(&before) > 3, "{}", charts(&before));
    assert_eq!(charts(&after), 3);
    assert!(length_spread(&after) < 1e-3, "{}", length_spread(&after));
    assert_clean(&after);
}

#[test]
fn a_seam_may_stop_partway() {
    // The top cap stays on, so the slit ends inside the surface.
    let base = format!("{LEG} | unwrap(islands=[\"cap_start\"]");
    let none = part(&format!("{base})"));
    let slit = part(&format!("{base}, seams=[[(0, 0.3, 0), (0, 0.3, 1.25)]])"));
    assert_eq!((charts(&none), charts(&slit)), (2, 2));
    assert!(length_spread(&slit) < length_spread(&none) * 0.9, "{} {}", length_spread(&slit), length_spread(&none));
    assert_clean(&slit);
    // Exactly the rim of the cap and the five edges up the back are cut.
    let back: Vec<usize> = open_edges(&slit)
        .difference(&open_edges(&none))
        .flat_map(|&(a, b)| [a, b])
        .collect();
    assert_eq!(back.len(), 10, "{back:?}");
    for v in back {
        let p = slit.verts[v];
        assert!(p.x.abs() < 1e-9 && (p.y - 0.3).abs() < 1e-9 && p.z <= 1.25 + 1e-9, "{p:?}");
    }
}

#[test]
fn paths_add_to_plane_seams() {
    let ball = "a = sphere(1, segs=24, rings=16)";
    let plane = "(0, 0, -0.8, 0, 0, -1)";
    let one = part(&format!("{ball} | unwrap(seams=[{plane}])"));
    let both = part(&format!("{ball} | unwrap(seams=[{plane}, [(0, 0.6, -0.8), (0, 1, 0), (0, 0.7, 0.7)]])"));
    assert_eq!((charts(&one), charts(&both)), (2, 2));
    assert!(open_edges(&one).is_subset(&open_edges(&both)));
    assert!(open_edges(&both).len() > open_edges(&one).len());
    assert_clean(&both);
}

#[test]
fn a_seam_that_cuts_nothing_is_an_error() {
    let err = |seam: &str| eval(&format!("{LEG} | unwrap(seams=[{seam}])")).err().unwrap();
    // Far from the surface.
    assert!(err("[(5, 0, 0), (5, 0, 2)]").contains("from the nearest edge"));
    // Both points on one vertex.
    assert!(err("[(0, 0.3, 1), (0, 0.3, 1.01)]").contains("same vertex"));
    // One edge in the middle of the surface does not open.
    assert!(err("[(0, 0.3, 0.75), (0, 0.3, 1)]").contains("cuts nothing"));
    assert!(err("[(0, 0.3, 0)]").contains("two or more points"));
    let apart = "a = box(1,1,1) | add(box(1,1,1, at=(3,0,0))) | unwrap(seams=[[(0.5,0.5,0.5), (2.5,0.5,0.5)]])";
    assert!(eval(apart).err().unwrap().contains("separate pieces"));
}

#[test]
fn cuts_added_to_avoid_folding_are_reported() {
    // Both rims are cut, so a seam that stops short leaves a band that cannot lie flat.
    let script = format!("{LEG} | unwrap({CAPS}, seams=[[(0, 0.3, 0), (0, 0.3, 1.25)]])");
    let (scene, lines) = eval(&script).unwrap();
    assert!(lines.iter().any(|l| l.contains("without folding")), "{lines:?}");
    assert_clean(scene.get_part("a").unwrap());
}

#[test]
fn the_geometry_is_untouched_and_the_result_repeats() {
    let script = format!("{LEG} | unwrap({CAPS}, seams=[bezier([(0,0.3,0),(0,0.3,1),(0,0.3,2)], segs=8)])");
    let (plain, a, b) = (part(LEG), part(&script), part(&script));
    assert_eq!(format!("{:?}", a.verts), format!("{:?}", plain.verts));
    for ((x, y), z) in a.faces.iter().zip(&b.faces).zip(&plain.faces) {
        assert_eq!(x.verts, z.verts);
        assert_eq!(x.uvs, y.uvs);
    }
}

fn flipped(mesh: &PolyMesh) -> usize {
    let mut n = 0;
    for (f, face) in mesh.faces.iter().enumerate() {
        for c in mesh.triangulate_face_corners(f) {
            let [a, b, c] = c.map(|c| face.uvs[c].map(f64::from));
            n += usize::from((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]) < -2e-10);
        }
    }
    n
}

/// A slit half way round a ball of several thousand faces: the solver has to run until it settles,
/// or the map folds and is cut into dozens of charts.
#[test]
fn a_slit_on_a_dense_mesh_stays_one_chart() {
    // Meridian arcs from the south pole through -Y.
    for (subdivisions, degrees) in [(3, 178.0_f64), (4, 60.0)] {
        let arc: Vec<String> = (0..13)
            .map(|i| {
                let t = (-90.0 + degrees * f64::from(i) / 12.0).to_radians();
                format!("(0, {}, {})", -t.cos(), t.sin())
            })
            .collect();
        let ball = part(&format!("a = icosphere(1) | subsurf({subdivisions}) | unwrap(seams=[[{}]])", arc.join(",")));
        assert_eq!((charts(&ball), flipped(&ball)), (1, 0), "subsurf({subdivisions}), {degrees} degrees");
    }
}

/// A short slit on a long dense cup crushes the closed end below what can be mapped, so it is cut:
/// into a few pieces, not dozens.
#[test]
fn a_dense_chart_that_must_be_cut_stays_in_few_pieces() {
    let points: Vec<String> = (0..=156).map(|i| format!("(0, 0, {})", f64::from(i) / 78.0)).collect();
    let script = format!(
        "a = tube([{}], r=0.3, segs=64) | unwrap(islands=[\"cap_start\"], seams=[[(0, 0.3, 0), (0, 0.3, 0.5)]])",
        points.join(",")
    );
    let cup = part(&script);
    assert!(charts(&cup) <= 8, "{}", charts(&cup));
    assert_eq!(flipped(&cup), 0);
}

/// The edges of a unit box, told apart by where their ends are.
fn box_edges(mesh: &PolyMesh, wanted: impl Fn(Vec3, Vec3) -> bool) -> std::collections::BTreeSet<(usize, usize)> {
    let mut out = std::collections::BTreeSet::new();
    for face in &mesh.faces {
        let n = face.verts.len();
        for k in 0..n {
            let (a, b) = (face.verts[k], face.verts[(k + 1) % n]);
            if wanted(mesh.verts[a], mesh.verts[b]) {
                out.insert((a.min(b), a.max(b)));
            }
        }
    }
    out
}

#[test]
fn an_edge_selector_picks_a_seam() {
    // Top rim and the four uprights: a lid and a cross-shaped net.
    let net = part(r#"a = box(1,1,1) | unwrap(seams=["between(top,sides)", "vertical"])"#);
    let lid = |a: Vec3, b: Vec3| a.z > 0.0 && b.z > 0.0;
    let upright = |a: Vec3, b: Vec3| (a.z - b.z).abs() > 0.5;
    assert_eq!(charts(&net), 2);
    assert_eq!(open_edges(&net), box_edges(&net, |a, b| lid(a, b) || upright(a, b)));
    assert_eq!(open_edges(&net).len(), 8);
    assert_clean(&net);
}

#[test]
fn a_crease_angle_picks_every_fold_above_it() {
    let all = part(r#"a = box(1,1,1) | unwrap(seams=["sharp:60"])"#);
    assert_eq!((charts(&all), open_edges(&all).len()), (6, 12));
    // The sides of a 16-sided cylinder fold by 22.5 degrees, its rims by 90: only the rims are cut.
    let rims = part(r#"a = cyl(0.5, 1, segs=16) | unwrap(seams=["sharp:40", [(0.5, 0, -0.5), (0.5, 0, 0.5)]])"#);
    assert_eq!(charts(&rims), 3);
    assert_eq!(open_edges(&rims).len(), 33);
    assert_clean(&rims);
}

#[test]
fn a_tag_border_picks_a_seam_and_the_result_repeats() {
    let borders = r#""between(tag:cap_start,sides)", "between(tag:cap_end,sides)""#;
    let script = format!("a = tube([(0,0,0),(0,0,1)], r=0.3, segs=12) | unwrap(seams=[{borders}, [(0,0.3,0), (0,0.3,1)]])");
    let (x, y) = (part(&script), part(&script));
    assert_eq!(charts(&x), 3);
    assert_eq!(open_edges(&x).len(), 25);
    for (a, b) in x.faces.iter().zip(&y.faces) {
        assert_eq!(a.uvs, b.uvs);
    }
}

#[test]
fn a_selector_or_plane_that_matches_nothing_says_so() {
    let err = |seam: &str| eval(&format!("a = box(1,1,1) | unwrap(seams=[{seam}])")).err().unwrap();
    assert!(err(r#""between(top,bottom)""#).contains("matches no edge"));
    assert!(err(r#""boundary""#).contains("matches no edge"));
    assert!(err(r#""sharp:120""#).contains("matches no edge"));
    assert!(err(r#""wobbly""#).contains("unknown edge selector"));
    let (_, lines) = eval("a = box(1,1,1) | unwrap(seams=[(0, 0, 5, 0, 0, 1)])").unwrap();
    assert!(lines.iter().any(|l| l.contains("has every face on one side")), "{lines:?}");
    let (_, lines) = eval("a = box(1,1,1) | unwrap(seams=[(0, 0, 0, 0, 0, 1)])").unwrap();
    assert!(!lines.iter().any(|l| l.contains("has every face on one side")), "{lines:?}");
}
