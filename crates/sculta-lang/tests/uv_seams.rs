//! Chosen UV seams.

use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

fn run(script: &str) -> Scene {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    scene
}

/// Number of UV islands: faces joined where an edge has the same UVs on both sides.
fn charts(script: &str) -> usize {
    let scene = run(script);
    let mesh = scene.get_part("a").expect("part a");
    let key = |f: usize, k: usize| {
        let face = &mesh.faces[f];
        (face.verts[k], (face.uvs[k][0] * 1e5).round() as i64, (face.uvs[k][1] * 1e5).round() as i64)
    };
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            i = p[i];
        }
        i
    }
    let mut seen = std::collections::BTreeMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        let n = face.verts.len();
        for k in 0..n {
            let (a, b) = (key(f, k), key(f, (k + 1) % n));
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

#[test]
fn seams_cut_only_where_asked() {
    let ball = "a = sphere(1, segs=16, rings=12)";
    assert_eq!(charts(&format!("{ball} | unwrap(seams=[(0, 0, 0, 0, 0, 1)])")), 2);
    assert_eq!(charts(&format!("{ball} | unwrap(seams=[(0, 0, 0, 0, 0, 1), (0, 0, 0, 1, 0, 0)])")), 4);
    assert_eq!(charts("a = box(1,1,1) | unwrap(islands=[\"top\"])"), 2);
}
