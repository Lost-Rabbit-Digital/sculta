//! Weight painting: brushes over the automatic weights, a heat map of one bone, and a check that
//! finds what still needs paint.

use super::{normalise, scene_part, Brush, BrushMode, Rig};
use crate::math::Vec3;
use crate::mesh::{Material, PolyMesh};
use crate::scene::Scene;
use std::collections::BTreeMap;

type Weights = Vec<(usize, f64)>;

/// Vertices joined to each vertex by a face edge.
pub(super) fn neighbours(mesh: &PolyMesh) -> Vec<Vec<usize>> {
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); mesh.verts.len()];
    for f in &mesh.faces {
        let n = f.verts.len();
        for i in 0..n {
            let (a, b) = (f.verts[i], f.verts[(i + 1) % n]);
            if !out[a].contains(&b) {
                out[a].push(b);
            }
            if !out[b].contains(&a) {
                out[b].push(a);
            }
        }
    }
    out
}

/// The name of the same bone on the other side: `LeftHand` and `RightHand`, `leg_l` and `leg_r`,
/// `thigh.L` and `thigh.R`, `ElbowL` and `ElbowR`. A bone in the middle is its own.
pub fn other_side(name: &str) -> String {
    for (a, b) in [("Left", "Right"), ("left", "right"), ("Right", "Left"), ("right", "left")] {
        if name.contains(a) {
            return name.replacen(a, b, 1);
        }
    }
    let swapped = match name.chars().last() {
        Some('L') => 'R',
        Some('R') => 'L',
        Some('l') if name.ends_with("_l") || name.ends_with(".l") => 'r',
        Some('r') if name.ends_with("_r") || name.ends_with(".r") => 'l',
        _ => return name.to_string(),
    };
    format!("{}{swapped}", &name[..name.len() - 1])
}

impl Brush {
    /// How much of the brush is felt at `p`, 0 to 1.
    fn amount(&self, p: Vec3) -> f64 {
        let reach = (p - Vec3::from_array(self.center)).len() / self.radius;
        if reach >= 1.0 {
            return 0.0;
        }
        let hard = self.hardness.clamp(0.0, 0.999);
        let fade = ((1.0 - reach) / (1.0 - hard)).min(1.0);
        self.strength.clamp(0.0, 1.0) * fade * fade * (3.0 - 2.0 * fade)
    }

    fn dab(&self, bone: usize, p: Vec3, out: &mut Weights) {
        let amount = self.amount(p);
        if amount <= 0.0 {
            return;
        }
        match self.mode {
            BrushMode::Add => {
                for (_, weight) in out.iter_mut() {
                    *weight *= 1.0 - amount;
                }
                match out.iter_mut().find(|(i, _)| *i == bone) {
                    Some((_, weight)) => *weight += amount,
                    None => out.push((bone, amount)),
                }
            }
            BrushMode::Erase => {
                // A vertex with no other bone has nothing to take over.
                if out.iter().any(|(i, w)| *i != bone && *w > 1e-6) {
                    for (_, w) in out.iter_mut().filter(|(i, _)| *i == bone) {
                        *w *= 1.0 - amount;
                    }
                    normalise(out);
                }
            }
            BrushMode::Smooth => {}
        }
    }
}

/// The four largest weights, summing to one.
fn trim(out: &mut Weights) {
    out.retain(|(_, w)| *w > 1e-6);
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(4);
    normalise(out);
}

impl Rig {
    fn index_of(&self, bone: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == bone)
    }

    /// The add and erase brushes of `part` applied to the weights of point `p`, then the four
    /// largest kept. Smooth brushes need the surface: see [`Rig::painted`].
    pub(super) fn apply_brushes(&self, part: &str, p: Vec3, mut out: Weights) -> Weights {
        for brush in self.weights.iter().filter(|b| b.part == part) {
            if let Some(bone) = self.index_of(&brush.bone) {
                brush.dab(bone, p, &mut out);
            }
        }
        trim(&mut out);
        out
    }

    /// Every brush of `part`, in the order it was painted, over the weights of `mesh`.
    pub(super) fn painted(&self, part: &str, mesh: &PolyMesh, mut weights: Vec<Weights>) -> Vec<Weights> {
        let brushes: Vec<&Brush> = self.weights.iter().filter(|b| b.part == part).collect();
        if brushes.iter().all(|b| b.mode != BrushMode::Smooth) {
            return mesh.verts.iter().zip(weights).map(|(&p, w)| self.apply_brushes(part, p, w)).collect();
        }
        let next = neighbours(mesh);
        for brush in brushes {
            if brush.mode != BrushMode::Smooth {
                if let Some(bone) = self.index_of(&brush.bone) {
                    mesh.verts.iter().zip(&mut weights).for_each(|(&p, w)| brush.dab(bone, p, w));
                }
                continue;
            }
            let felt: Vec<(usize, f64)> = mesh.verts.iter().enumerate().map(|(i, &p)| (i, brush.amount(p))).filter(|x| x.1 > 0.0 && !next[x.0].is_empty()).collect();
            for _ in 0..4 {
                let fresh: Vec<Weights> = felt
                    .iter()
                    .map(|&(i, amount)| {
                        let mut sum: BTreeMap<usize, f64> = weights[i].iter().map(|&(b, w)| (b, w * (1.0 - amount))).collect();
                        let share = amount / next[i].len() as f64;
                        for &n in &next[i] {
                            for &(b, w) in &weights[n] {
                                *sum.entry(b).or_default() += w * share;
                            }
                        }
                        sum.into_iter().collect()
                    })
                    .collect();
                for (&(i, _), w) in felt.iter().zip(fresh) {
                    weights[i] = w;
                }
            }
        }
        weights.iter_mut().for_each(trim);
        weights
    }

    /// The scene as a heat map of one bone's weight: dark blue where it has none, through green
    /// and yellow to red where the surface is all its own. Unbound parts are grey.
    pub fn heat_mesh(&self, scene: &Scene, bone: &str) -> Result<(PolyMesh, String), String> {
        self.validate()?;
        let Some(index) = self.index_of(bone) else {
            let have: Vec<&str> = self.bones.iter().map(|b| b.name.as_str()).collect();
            return Err(format!("weights: unknown bone '{bone}' (have: {})", have.join(", ")));
        };
        const STEPS: usize = 32;
        let heat = |w: f64| -> [f32; 4] {
            const RAMP: [[f32; 3]; 5] = [[0.10, 0.12, 0.38], [0.10, 0.55, 0.85], [0.20, 0.78, 0.30], [0.96, 0.85, 0.15], [0.90, 0.15, 0.10]];
            let x = w.clamp(0.0, 1.0) * 4.0;
            let i = (x as usize).min(3);
            let f = (x - i as f64) as f32;
            [0, 1, 2, 3].map(|c| if c == 3 { 1.0 } else { RAMP[i][c] + (RAMP[i + 1][c] - RAMP[i][c]) * f })
        };
        let mut materials: Vec<Material> = (0..=STEPS)
            .map(|i| Material { name: format!("heat{i}"), color: heat(i as f64 / STEPS as f64), ..Material::default() })
            .collect();
        materials.push(Material { name: "unbound".into(), color: [0.45, 0.45, 0.45, 1.0], ..Material::default() });
        let mut out: Option<PolyMesh> = None;
        let (mut touched, mut owned) = (0, 0);
        for node in scene.placed_nodes() {
            let mut mesh = node.world_mesh().into_owned();
            self.drop_end_rings(node.name, &mut mesh);
            let all = self.part_skin_weights(node.name, &mesh, &|name| scene_part(self, scene, name))?;
            let of = |v: usize| all[v].iter().find(|w| w.0 == index).map_or(0.0, |w| w.1);
            touched += (0..all.len()).filter(|&v| of(v) > 0.01).count();
            owned += (0..all.len()).filter(|&v| of(v) >= 0.5).count();
            for face in &mut mesh.faces {
                let mean = face.verts.iter().map(|&v| of(v)).sum::<f64>() / face.verts.len().max(1) as f64;
                let bound = face.verts.iter().any(|&v| !all[v].is_empty());
                face.mat_id = if bound { (mean * STEPS as f64).round() as u16 } else { STEPS as u16 + 1 };
                face.colors.clear();
            }
            mesh.materials = materials.clone();
            match &mut out {
                None => out = Some(mesh),
                Some(acc) => acc.append_mesh(&mesh),
            }
        }
        Ok((out.ok_or("scene has no parts")?, format!("weights of {bone}: {touched} vertices follow it, {owned} mostly; blue 0, green 0.5, red 1")))
    }

    /// What the weights of the bent parts still need, one line each with the place to paint:
    /// patches that follow a bone they are not joined to, skin that follows the other side's bone,
    /// and bones that move nothing. Empty when there is nothing to do.
    pub fn weight_faults(&self, scene: &Scene) -> Result<Vec<String>, String> {
        self.validate()?;
        let mut faults = Vec::new();
        let mut moves = vec![false; self.bones.len()];
        let mut asked = vec![false; self.bones.len()];
        for node in scene.placed_nodes() {
            let Some(bind) = self.bind.get(node.name) else { continue };
            for i in bind.bones().iter().filter_map(|b| self.index_of(b)) {
                asked[i] = true;
            }
            let mut mesh = node.world_mesh().into_owned();
            self.drop_end_rings(node.name, &mut mesh);
            let all = self.part_skin_weights(node.name, &mesh, &|name| scene_part(self, scene, name))?;
            for &(i, w) in all.iter().flatten() {
                moves[i] |= w > 0.2;
            }
            if bind.bones().len() < 2 {
                continue;
            }
            let next = neighbours(&mesh);
            let owner: Vec<Option<usize>> = all.iter().map(|w| w.first().map(|x| x.0)).collect();
            let group = |same: &dyn Fn(usize, usize) -> bool| {
                let mut id = vec![usize::MAX; owner.len()];
                let mut groups: Vec<Vec<usize>> = Vec::new();
                for start in 0..owner.len() {
                    if id[start] != usize::MAX {
                        continue;
                    }
                    let (mut found, mut stack) = (Vec::new(), vec![start]);
                    id[start] = groups.len();
                    while let Some(v) = stack.pop() {
                        found.push(v);
                        for &n in &next[v] {
                            if id[n] == usize::MAX && same(v, n) {
                                id[n] = groups.len();
                                stack.push(n);
                            }
                        }
                    }
                    groups.push(found);
                }
                (id, groups)
            };
            let (shell, _) = group(&|_, _| true);
            let (_, patches) = group(&|a, b| owner[a] == owner[b]);
            // The biggest patch of each bone on each closed shell is where it belongs.
            let mut main: BTreeMap<(usize, usize), usize> = BTreeMap::new();
            for (k, patch) in patches.iter().enumerate() {
                let Some(bone) = owner[patch[0]] else { continue };
                let best = main.entry((shell[patch[0]], bone)).or_insert(k);
                if patches[*best].len() < patch.len() {
                    *best = k;
                }
            }
            let spot = |patch: &[usize]| {
                let c = patch.iter().fold(Vec3::ZERO, |a, &v| a + mesh.verts[v]) * (1.0 / patch.len() as f64);
                let near = patch.iter().copied().min_by(|&a, &b| (mesh.verts[a] - c).len().total_cmp(&(mesh.verts[b] - c).len())).unwrap_or(patch[0]);
                let at = mesh.verts[near];
                (at, patch.iter().map(|&v| (mesh.verts[v] - at).len()).fold(0.0, f64::max))
            };
            let edge = next.iter().enumerate().flat_map(|(a, l)| l.iter().map(move |&b| (a, b))).map(|(a, b)| (mesh.verts[a] - mesh.verts[b]).len()).sum::<f64>()
                / next.iter().map(Vec::len).sum::<usize>().max(1) as f64;
            let middle = |patch: &[usize]| patch.iter().fold(Vec3::ZERO, |a, &v| a + mesh.verts[v]) * (1.0 / patch.len() as f64);
            // A tail that ends in two flippers: two patches of one bone, each the other's mirror image.
            let twins = |a: &[usize], b: &[usize]| {
                let (p, q) = (middle(a), middle(b));
                a.len().abs_diff(b.len()) * 5 <= a.len() && ((Vec3::new(-p.x, p.y, p.z) - q).len() < edge || (Vec3::new(p.x, -p.y, p.z) - q).len() < edge)
            };
            for (k, patch) in patches.iter().enumerate() {
                let Some(bone) = owner[patch[0]] else { continue };
                let best = main[&(shell[patch[0]], bone)];
                if best == k || (patch.len() >= 6 && twins(patch, &patches[best])) {
                    continue;
                }
                // The bone most of the skin around it follows.
                let mut around: BTreeMap<usize, usize> = BTreeMap::new();
                for n in patch.iter().flat_map(|&v| &next[v]).filter_map(|&n| owner[n]).filter(|&b| b != bone) {
                    *around.entry(n).or_default() += 1;
                }
                let Some((&better, _)) = around.iter().max_by_key(|x| x.1) else { continue };
                // Two bones that share a vertex almost evenly swap places without anything to see.
                let of = |v: usize, b: usize| all[v].iter().find(|w| w.0 == b).map_or(0.0, |w| w.1);
                if patch.iter().map(|&v| of(v, bone) - of(v, better)).sum::<f64>() < 0.15 * patch.len() as f64 {
                    continue;
                }
                let (at, wide) = spot(patch);
                faults.push(format!(
                    "'{}': {} vertices follow {} apart from the rest of it; paint them: weight(\"{}\", \"{}\", ({:.3}, {:.3}, {:.3}), {:.3}, hardness=0.6)",
                    node.name, patch.len(), self.bones[bone].name, node.name, self.bones[better].name, at.x, at.y, at.z, wide + edge
                ));
            }
            // Skin on one side that follows a bone of the other.
            for (i, bone) in self.bones.iter().enumerate() {
                let Some(twin) = self.bone(&other_side(&bone.name)).filter(|t| t.name != bone.name) else { continue };
                let (mine, its) = (Vec3::from_array(bone.head) + Vec3::from_array(bone.tail), Vec3::from_array(twin.head) + Vec3::from_array(twin.tail));
                let across = mine - its;
                if across.len() < 1e-9 {
                    continue;
                }
                let (mid, across) = ((mine + its) * 0.25, across.normalized());
                let wrong: Vec<usize> = (0..owner.len()).filter(|&v| owner[v] == Some(i) && (mesh.verts[v] - mid).dot(across) < -0.75 * edge).collect();
                if !wrong.is_empty() {
                    let (at, wide) = spot(&wrong);
                    faults.push(format!(
                        "'{}': {} vertices on the other side follow {}; paint them: weight(\"{}\", \"{}\", ({:.3}, {:.3}, {:.3}), {:.3}, mode=\"erase\")",
                        node.name, wrong.len(), bone.name, node.name, bone.name, at.x, at.y, at.z, wide + edge
                    ));
                }
            }
        }
        let idle: Vec<&str> = (0..self.bones.len()).filter(|&i| asked[i] && !moves[i]).map(|i| self.bones[i].name.as_str()).collect();
        if !idle.is_empty() {
            faults.push(format!("bones that move nothing (no vertex follows them by more than 0.2): {}", idle.join(", ")));
        }
        Ok(faults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Bind, Bone, Skin};

    /// A bar along X from 0 to 2, a ring every 0.1, on two bones that meet at 1.
    fn bar() -> (Rig, PolyMesh) {
        let mut mesh = PolyMesh::new();
        for i in 0..=20 {
            for (y, z) in [(-0.1, -0.1), (0.1, -0.1), (0.1, 0.1), (-0.1, 0.1)] {
                mesh.verts.push(Vec3::new(f64::from(i) * 0.1, y, z));
            }
        }
        for i in 0..20 {
            for k in 0..4 {
                let (a, b) = (i * 4 + k, i * 4 + (k + 1) % 4);
                mesh.add_face(vec![a, a + 4, b + 4, b], 0, None);
            }
        }
        let bone = |name: &str, parent: &str, a: f64, b: f64| Bone { name: name.into(), parent: parent.into(), head: [a, 0.0, 0.0], tail: [b, 0.0, 0.0], rest: None, orient: false };
        let mut rig = Rig { bones: vec![bone("A", "", 0.0, 1.0), bone("B", "A", 1.0, 2.0)], ..Rig::default() };
        rig.bind.insert("bar".into(), Bind::Many(vec!["A".into(), "B".into()]));
        rig.skin.insert("bar".into(), Skin { smooth: 1, influences: 4, falloff: 4.0 });
        (rig, mesh)
    }

    fn brush(bone: &str, x: f64, radius: f64, mode: BrushMode) -> Brush {
        Brush { part: "bar".into(), bone: bone.into(), center: [x, 0.0, 0.0], radius, strength: 1.0, hardness: 0.0, mode }
    }

    fn of(rig: &Rig, mesh: &PolyMesh, bone: usize, ring: usize) -> f64 {
        rig.mesh_skin_weights("bar", mesh)[ring * 4].iter().find(|w| w.0 == bone).map_or(0.0, |w| w.1)
    }

    #[test]
    fn erase_gives_the_weight_back_and_never_empties_a_vertex() {
        let (mut rig, mesh) = bar();
        assert!(of(&rig, &mesh, 0, 11) > 0.0, "the joint blends");
        rig.weights.push(brush("A", 1.1, 0.5, BrushMode::Erase));
        assert!(of(&rig, &mesh, 0, 11) < 0.1);
        rig.weights.push(brush("A", 0.2, 0.5, BrushMode::Erase));
        assert_eq!(of(&rig, &mesh, 0, 2), 1.0, "it has no other bone");
        for w in rig.mesh_skin_weights("bar", &mesh) {
            assert!((w.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn smooth_softens_a_joint_and_only_inside_its_radius() {
        let (mut rig, mesh) = bar();
        let before: Vec<f64> = (0..=20).map(|r| of(&rig, &mesh, 1, r)).collect();
        rig.weights.push(brush("", 1.0, 0.45, BrushMode::Smooth));
        rig.validate().expect("a smooth brush needs no bone");
        let after: Vec<f64> = (0..=20).map(|r| of(&rig, &mesh, 1, r)).collect();
        let steepest = |w: &[f64]| w.windows(2).map(|p| p[1] - p[0]).fold(0.0, f64::max);
        assert!(steepest(&after) < 0.8 * steepest(&before), "{before:?} {after:?}");
        assert_eq!((before[2], before[18]), (after[2], after[18]));
    }

    #[test]
    fn a_stray_patch_is_found_and_the_advice_cures_it() {
        let (mut rig, mesh) = bar();
        let mut scene = Scene::new();
        scene.set_part("bar", mesh).expect("part");
        assert_eq!(rig.weight_faults(&scene).expect("runs"), Vec::<String>::new());
        rig.weights.push(Brush { hardness: 0.6, ..brush("B", 0.1, 0.25, BrushMode::Add) });
        let faults = rig.weight_faults(&scene).expect("runs");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert!(faults[0].contains("follow B apart") && faults[0].contains("weight(\"bar\", \"A\", (0.1"), "{faults:?}");
        rig.weights.push(Brush { radius: 0.4, hardness: 0.6, ..brush("A", 0.1, 0.4, BrushMode::Add) });
        assert_eq!(rig.weight_faults(&scene).expect("runs"), Vec::<String>::new());
    }

    #[test]
    fn sides_swap_in_every_spelling() {
        for (a, b) in [("LeftHand", "RightHand"), ("leg_l", "leg_r"), ("thigh.L", "thigh.R"), ("ElbowL", "ElbowR"), ("Spine", "Spine"), ("Tail1", "Tail1")] {
            assert_eq!((other_side(a), other_side(b)), (b.to_string(), a.to_string()));
        }
    }
}
