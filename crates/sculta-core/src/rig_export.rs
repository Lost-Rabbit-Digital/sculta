//! Rigged `.glb` export: the scene's meshes, a skeleton, skin weights and animation clips, so a
//! model posed with [`crate::rig`] reaches a game engine without a trip through Blender.
//!
//! Opt-in only. The ordinary export is untouched and stays the unskinned rest pose.
//!
//! Joints carry no rest rotation: each sits at its bone's `head` on the model's own axes, so a
//! clip rotation is written as authored and the export moves exactly like the posed preview.

use crate::export_opts::{patch_glb_json, prepare_part};
use crate::instancing::{GlbSceneOptions, SceneExportNode, Trs};
use crate::math::Vec3;
use crate::mesh::PolyMesh;
use crate::rig::{Clip, Rig};
use crate::scene::{Scene, SceneError};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// Clip samples per second, matching `tools/lrd/rig_model.py`.
const FPS: f64 = 30.0;
/// Longest clip that is written, so a stray key time cannot allocate without bound.
const MAX_CLIP_SECONDS: f64 = 600.0;

/// A rigged export and what the caller should know about it.
pub struct RiggedGlb {
    pub bytes: Vec<u8>,
    /// Parts with no `bind`, written as ordinary static meshes.
    pub unbound: Vec<String>,
    pub bones: usize,
    pub clips: usize,
}

impl Scene {
    /// Export ALL parts as a Y-up `.glb` skinned to `rig`, with one animation per clip.
    pub fn export_rigged_glb(&self, rig: &Rig) -> Result<RiggedGlb, SceneError> {
        self.require_unperturbed_session()?;
        if rig.is_empty() {
            return Err(SceneError::OpFailed(
                "no rig: define bones with bone(...) in the script or pass a rig JSON".into(),
            ));
        }
        rig.validate().map_err(SceneError::OpFailed)?;
        rigged(self, rig).map_err(SceneError::OpFailed)
    }

    /// Write [`Scene::export_rigged_glb`] to `path`, and the rig's spring bones to
    /// `<path>.springs.json`. Returns notes for the caller to show.
    pub fn export_rigged_glb_path(&self, rig: &Rig, path: &Path) -> Result<Vec<String>, SceneError> {
        let out = self.export_rigged_glb(rig)?;
        let write = |to: &Path, data: &[u8]| {
            std::fs::write(to, data)
                .map_err(|e| SceneError::OpFailed(format!("write {}: {e}", to.display())))
        };
        write(path, &out.bytes)?;
        let mut springs = path.as_os_str().to_owned();
        springs.push(".springs.json");
        let text = serde_json::to_string_pretty(&springs_with_end_length(rig, self.unit.meters_per_unit()))
            .map_err(|e| SceneError::OpFailed(e.to_string()))?;
        write(Path::new(&springs), text.as_bytes())?;
        let mut hit_path = path.as_os_str().to_owned();
        hit_path.push(".hitboxes.json");
        let hits = hitboxes_json(self, rig, self.unit.meters_per_unit()).map_err(SceneError::OpFailed)?;
        let hit_count = hits["bones"].as_array().map_or(0, Vec::len);
        let text = serde_json::to_string_pretty(&hits).map_err(|e| SceneError::OpFailed(e.to_string()))?;
        write(Path::new(&hit_path), text.as_bytes())?;
        let mut notes = vec![format!(
            "rigged {}: {} bones, {} clips, {} spring chains",
            path.display(),
            out.bones,
            out.clips,
            rig.springs.len()
        )];
        notes.push(format!("{hit_count} bone hitboxes + body capsule in {}", Path::new(&hit_path).display()));
        if !out.unbound.is_empty() {
            notes.push(format!("parts with no bind() are static, not skinned: {}", out.unbound.join(", ")));
        }
        Ok(notes)
    }
}

/// The rig's springs, with a missing `end_length` taken from the end bone, in metres. Without it
/// the last joint would swing on a stub instead of the length that was modelled. Each also gets
/// `end_axis`, the joint axis (Godot Y-up) nearest to head -> tail of the end bone: joints carry
/// no rest rotation, so Godot's default "from parent" direction would point the extended end
/// along the parent link instead of along the bone, and the chain would swing off its rest pose.
fn springs_with_end_length(rig: &Rig, k: f64) -> Vec<Value> {
    let mut springs = rig.springs.clone();
    for spring in &mut springs {
        let end = spring.get("end").and_then(Value::as_str).and_then(|name| rig.bone(name));
        if let (Some(bone), Some(map)) = (end, spring.as_object_mut()) {
            let length = (Vec3::from_array(bone.tail) - Vec3::from_array(bone.head)).len() * k;
            map.entry("end_length").or_insert_with(|| length.into());
            map.entry("end_axis").or_insert_with(|| end_axis(yup(std::array::from_fn(|i| bone.tail[i] - bone.head[i]))).into());
        }
    }
    springs
}

/// "+X", "-Y" ... : the axis `d` points along most.
fn end_axis(d: [f64; 3]) -> &'static str {
    let i = (0..3).max_by(|&a, &b| d[a].abs().total_cmp(&d[b].abs())).unwrap_or(1);
    match (i, d[i] < 0.0) {
        (0, false) => "+X",
        (0, true) => "-X",
        (1, false) => "+Y",
        (1, true) => "-Y",
        (_, false) => "+Z",
        (_, true) => "-Z",
    }
}

fn rigged(scene: &Scene, rig: &Rig) -> Result<RiggedGlb, String> {
    // Skinned meshes ignore their node transform, so every vertex is written in world space.
    let mut names: Vec<String> = Vec::new();
    let mut meshes: Vec<Arc<PolyMesh>> = Vec::new();
    for node in scene.placed_nodes() {
        let (prepared, pivot) =
            prepare_part(&Arc::new(node.world_mesh().into_owned()), &scene.export_settings);
        let mut mesh = (*prepared).clone();
        if pivot.len_sq() > 0.0 {
            mesh.translate(pivot);
        }
        names.push(node.name.to_string());
        meshes.push(Arc::new(mesh));
    }
    if let Some(missing) = rig.bind.keys().find(|p| !names.contains(*p)) {
        return Err(format!("rig binds part '{missing}', which is not in the scene"));
    }
    let nodes: Vec<SceneExportNode<'_>> = names
        .iter()
        .zip(&meshes)
        .map(|(name, mesh)| SceneExportNode { name, group: None, mesh, trs: Trs::IDENTITY })
        .collect();
    let options = GlbSceneOptions {
        yup: true,
        deduplicate: false,
        gpu_instancing: false,
        preserve_node_names: true,
    };
    let unit = scene.unit;
    let glb = crate::export::write_scene_glb_bytes_with_options(&nodes, unit, options)?;
    let glb = crate::export_opts::add_glb_provenance(&glb, unit, &[])?;
    let glb = scene.add_markers_glb(glb, true)?;
    let glb = scene.mark_approximate_glb(glb)?;

    let (mut json, mut bin) = split_glb(&glb)?;
    let k = unit.meters_per_unit();
    let mut unbound = Vec::new();
    add_skin(rig, &names, k, &mut json, &mut bin, &mut unbound)?;
    let clips = add_clips(rig, k, &mut json, &mut bin)?;
    Ok(RiggedGlb {
        bytes: join_glb(&glb, json, bin)?,
        unbound,
        bones: rig.bones.len(),
        clips,
    })
}

/// Hitbox capsules in Godot terms (Y-up metres): per bone, the offset from the bone head and
/// the capsule axis; plus one upright `body` capsule around every bound vertex, for a
/// `CharacterBody3D`. Bones carry no rest rotation, so bone space is the model axes.
pub fn hitboxes_json(scene: &Scene, rig: &Rig, k: f64) -> Result<Value, String> {
    let hits = rig.hitboxes(scene)?;
    let bones: Vec<Value> = hits
        .iter()
        .map(|h| {
            let head = rig.bone(&h.bone).map(|b| Vec3::from_array(b.head)).unwrap_or(h.centre);
            let off = (h.centre - head).to_array().map(|v| v * k);
            json!({
                "bone": h.bone,
                "offset": yup(off),
                "axis": yup(h.axis.to_array()),
                "radius": h.radius * k,
                "height": h.height * k,
            })
        })
        .collect();
    let mut pts: Vec<Vec3> = Vec::new();
    for node in scene.placed_nodes() {
        if rig.bind.contains_key(node.name) {
            pts.extend(node.world_mesh().verts.iter().copied());
        }
    }
    let body = if pts.is_empty() {
        Value::Null
    } else {
        let (mut lo, mut hi) = (Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY), Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY));
        for p in &pts {
            lo = Vec3::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = Vec3::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        let (cx, cy) = ((lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5);
        // Arms out wide should not make the body fat: 80th percentile of horizontal reach.
        let mut r: Vec<f64> = pts.iter().map(|p| ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt()).collect();
        r.sort_by(f64::total_cmp);
        let radius = r[((r.len() - 1) as f64 * 0.8).round() as usize].max(1e-6);
        let height = (hi.z - lo.z).max(2.0 * radius);
        json!({
            "centre": yup([cx * k, cy * k, (lo.z + hi.z) * 0.5 * k]),
            "radius": radius * k,
            "height": height * k,
        })
    };
    Ok(json!({ "bones": bones, "body": body }))
}

/// Model (Z-up) to glTF (Y-up) axes.
fn yup(v: [f64; 3]) -> [f64; 3] {
    [v[0], v[2], -v[1]]
}

fn split_glb(glb: &[u8]) -> Result<(Value, Vec<u8>), String> {
    let word = |at: usize| -> Result<usize, String> {
        let b = glb.get(at..at + 4).ok_or("truncated glb")?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let json_len = word(12)?;
    let json = glb.get(20..20 + json_len).ok_or("truncated glTF JSON chunk")?;
    let bin_at = 20 + json_len;
    let bin = glb.get(bin_at + 8..bin_at + 8 + word(bin_at)?).ok_or("truncated glTF BIN chunk")?;
    Ok((serde_json::from_slice(json).map_err(|e| format!("glTF JSON: {e}"))?, bin.to_vec()))
}

fn join_glb(original: &[u8], json: Value, mut bin: Vec<u8>) -> Result<Vec<u8>, String> {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut json = json;
    json["buffers"][0]["byteLength"] = json!(bin.len());
    // `patch_glb_json` keeps whatever follows the JSON chunk, so hand it the new BIN chunk.
    let json_len = u32::from_le_bytes([original[12], original[13], original[14], original[15]]) as usize;
    let mut with_bin = original[..20 + json_len].to_vec();
    with_bin.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    with_bin.extend_from_slice(b"BIN\0");
    with_bin.extend_from_slice(&bin);
    patch_glb_json(&with_bin, |root| *root = json)
}

fn push(json: &mut Value, key: &str, value: Value) -> usize {
    if !json[key].is_array() {
        json[key] = json!([]);
    }
    let list = json[key].as_array_mut().expect("set above");
    list.push(value);
    list.len() - 1
}

/// Append `data` to the buffer and return the index of a new accessor over it.
fn accessor(
    json: &mut Value,
    bin: &mut Vec<u8>,
    data: &[u8],
    component: u32,
    count: usize,
    kind: &str,
    target: Option<u32>,
) -> usize {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut view = json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()});
    if let Some(t) = target {
        view["target"] = json!(t);
    }
    bin.extend_from_slice(data);
    let view = push(json, "bufferViews", view);
    push(
        json,
        "accessors",
        json!({"bufferView": view, "componentType": component, "count": count, "type": kind}),
    )
}

fn floats(values: impl IntoIterator<Item = f64>) -> Vec<u8> {
    values.into_iter().flat_map(|v| (v as f32).to_le_bytes()).collect()
}

/// The positions of an accessor this crate wrote (tightly packed float VEC3).
fn positions(json: &Value, bin: &[u8], index: usize) -> Result<Vec<[f32; 3]>, String> {
    let bad = || "malformed POSITION accessor".to_string();
    let acc = &json["accessors"][index];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or_else(bad)? as usize];
    let at = view["byteOffset"].as_u64().ok_or_else(bad)? as usize;
    let count = acc["count"].as_u64().ok_or_else(bad)? as usize;
    let data = bin.get(at..at + count * 12).ok_or_else(bad)?;
    Ok(data
        .chunks_exact(12)
        .map(|c| std::array::from_fn(|i| f32::from_le_bytes([c[i * 4], c[i * 4 + 1], c[i * 4 + 2], c[i * 4 + 3]])))
        .collect())
}

/// Joint node index of bone `i`; joints are appended in rig order starting at `first`.
fn add_skin(
    rig: &Rig,
    parts: &[String],
    k: f64,
    json: &mut Value,
    bin: &mut Vec<u8>,
    unbound: &mut Vec<String>,
) -> Result<(), String> {
    let first = json["nodes"].as_array().map_or(0, Vec::len);
    let index_of = |name: &str| rig.bones.iter().position(|b| b.name == name);
    for bone in &rig.bones {
        let parent = index_of(&bone.parent).map_or([0.0; 3], |p| rig.bones[p].head);
        let local = yup(std::array::from_fn(|i| (bone.head[i] - parent[i]) * k));
        push(json, "nodes", json!({"name": bone.name, "translation": local.map(|v| v as f32)}));
    }
    let mut roots = Vec::new();
    for (i, bone) in rig.bones.iter().enumerate() {
        match index_of(&bone.parent) {
            Some(p) => {
                let parent = &mut json["nodes"][first + p];
                push(parent, "children", json!(first + i));
            }
            None => roots.push(first + i),
        }
    }
    let skeleton = push(json, "nodes", json!({"name": "Skeleton", "children": roots}));
    push(&mut json["scenes"][0], "nodes", json!(skeleton));

    // Column-major inverse bind matrices: the joints are unrotated, so each is a translation.
    let inverse = rig.bones.iter().flat_map(|b| {
        let h = yup(b.head.map(|v| v * k));
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -h[0], -h[1], -h[2], 1.0]
    });
    let inverse = accessor(json, bin, &floats(inverse), 5126, rig.bones.len(), "MAT4", None);
    let joints: Vec<usize> = (0..rig.bones.len()).map(|i| first + i).collect();
    let skin = push(
        json,
        "skins",
        json!({"name": "Skeleton", "skeleton": skeleton, "joints": joints, "inverseBindMatrices": inverse}),
    );

    for name in parts {
        if !rig.bind.contains_key(name) {
            unbound.push(name.clone());
            continue;
        }
        // Part nodes precede the joints; a marker or group node can share the name but has no mesh.
        let node = (0..first)
            .find(|&n| json["nodes"][n]["name"] == name.as_str() && !json["nodes"][n]["mesh"].is_null() && json["nodes"][n]["skin"].is_null());
        // An empty part is not written at all.
        let Some(node) = node else { continue };
        json["nodes"][node]["skin"] = json!(skin);
        let mesh = json["nodes"][node]["mesh"].as_u64().ok_or("mesh node without a mesh")? as usize;
        let prims = json["meshes"][mesh]["primitives"].as_array().map_or(0, Vec::len);
        for p in 0..prims {
            let attr = &json["meshes"][mesh]["primitives"][p]["attributes"];
            let position = attr["POSITION"].as_u64().ok_or("primitive without POSITION")? as usize;
            let verts = positions(json, bin, position)?;
            let mut joint_bytes = Vec::with_capacity(verts.len() * 8);
            let mut weights = Vec::with_capacity(verts.len() * 4);
            for v in &verts {
                let [x, y, z] = v.map(f64::from);
                let model = Vec3::new(x / k, -z / k, y / k);
                let mut j = [0u16; 4];
                let mut w = [0.0f64; 4];
                for (slot, (bone, weight)) in rig.skin_weights(name, model).into_iter().enumerate() {
                    // glTF wants joint 0 wherever the weight is zero.
                    if weight as f32 > 0.0 {
                        j[slot] = bone as u16;
                        w[slot] = weight;
                    }
                }
                joint_bytes.extend(j.iter().flat_map(|v| v.to_le_bytes()));
                weights.extend(w);
            }
            let j = accessor(json, bin, &joint_bytes, 5123, verts.len(), "VEC4", Some(34962));
            let w = accessor(json, bin, &floats(weights), 5126, verts.len(), "VEC4", Some(34962));
            let attr = &mut json["meshes"][mesh]["primitives"][p]["attributes"];
            attr["JOINTS_0"] = json!(j);
            attr["WEIGHTS_0"] = json!(w);
        }
    }
    Ok(())
}

/// Every key time plus a steady grid, so angle-by-angle interpolation survives the trip to
/// quaternion keys.
fn sample_times(clip: &Clip) -> Result<Vec<f64>, String> {
    let length = clip.duration().max(0.0);
    if !length.is_finite() || length > MAX_CLIP_SECONDS {
        return Err(format!("rig: a clip longer than {MAX_CLIP_SECONDS} seconds is not exported"));
    }
    let mut times: Vec<f64> = (0..=(length * FPS).floor() as usize).map(|i| i as f64 / FPS).collect();
    times.extend(clip.tracks.values().flatten().filter_map(|k| k.first().copied()));
    times.push(length);
    times.retain(|t| (0.0..=length).contains(t));
    times.sort_by(f64::total_cmp);
    // Times are stored as f32, which must still increase strictly.
    times.dedup_by(|a, b| *a - *b < 1e-4);
    Ok(times)
}

/// `rot(rx, ry, rz)` (`Rz*Ry*Rx`) as a glTF `[x, y, z, w]` quaternion on Y-up axes.
fn quaternion(rx: f64, ry: f64, rz: f64) -> [f64; 4] {
    let half = |deg: f64| (deg.to_radians() * 0.5).sin_cos();
    let ((sx, cx), (sy, cy), (sz, cz)) = (half(rx), half(ry), half(rz));
    let x = sx * cy * cz - cx * sy * sz;
    let y = cx * sy * cz + sx * cy * sz;
    let z = cx * cy * sz - sx * sy * cz;
    let w = cx * cy * cz + sx * sy * sz;
    let [x, y, z] = yup([x, y, z]);
    [x, y, z, w]
}

fn add_clips(rig: &Rig, k: f64, json: &mut Value, bin: &mut Vec<u8>) -> Result<usize, String> {
    let skeleton_start = json["skins"][0]["joints"][0].as_u64().ok_or("no skin")? as usize;
    let mut written = 0;
    for (name, clip) in &rig.anims {
        if clip.tracks.values().all(Vec::is_empty) {
            continue;
        }
        let times = sample_times(clip)?;
        let poses: Vec<_> = times.iter().map(|&t| Rig::sample(clip, t)).collect();
        let input = accessor(json, bin, &floats(times.iter().copied()), 5126, times.len(), "SCALAR", None);
        json["accessors"][input]["min"] = json!([times[0] as f32]);
        json["accessors"][input]["max"] = json!([times[times.len() - 1] as f32]);
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        for (i, bone) in rig.bones.iter().enumerate() {
            let Some(keys) = clip.tracks.get(&bone.name).filter(|k| !k.is_empty()) else {
                continue;
            };
            let values: Vec<[f64; 6]> = poses.iter().map(|p| p.get(&bone.name).copied().unwrap_or([0.0; 6])).collect();
            let node = skeleton_start + i;
            let mut channel = |json: &mut Value, bin: &mut Vec<u8>, path: &str, kind: &str, data: Vec<u8>| {
                let output = accessor(json, bin, &data, 5126, times.len(), kind, None);
                channels.push(json!({"sampler": samplers.len(), "target": {"node": node, "path": path}}));
                samplers.push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
            };
            let mut previous = [0.0, 0.0, 0.0, 1.0];
            let rotations: Vec<f64> = values
                .iter()
                .flat_map(|v| {
                    let mut q = quaternion(v[0], v[1], v[2]);
                    // Keep neighbours in the same hemisphere so the engine takes the short way.
                    if q.iter().zip(previous).map(|(a, b)| a * b).sum::<f64>() < 0.0 {
                        q = q.map(|c| -c);
                    }
                    previous = q;
                    q
                })
                .collect();
            channel(json, bin, "rotation", "VEC4", floats(rotations));
            if keys.iter().any(|key| key.len() == 7 && key[4..].iter().any(|v| *v != 0.0)) {
                let rest = json["nodes"][node]["translation"].clone();
                let rest: [f64; 3] = std::array::from_fn(|i| rest[i].as_f64().unwrap_or(0.0));
                let moved = values.iter().flat_map(|v| {
                    let offset = yup([v[3] * k, v[4] * k, v[5] * k]);
                    std::array::from_fn::<f64, 3, _>(|i| rest[i] + offset[i])
                });
                channel(json, bin, "translation", "VEC3", floats(moved));
            }
        }
        push(json, "animations", json!({"name": name, "samplers": samplers, "channels": channels}));
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quaternion_matches_the_preview_rotation_matrix() {
        for (rx, ry, rz) in [(35.0, 0.0, 0.0), (10.0, 160.0, -20.0), (-90.0, 45.0, 170.0)] {
            let p = Vec3::new(0.3, -1.2, 0.7);
            let want = yup(p.mul_mat3(&Vec3::euler_xyz_deg_matrix(rx, ry, rz)).to_array());
            let [x, y, z, w] = quaternion(rx, ry, rz);
            let q = Vec3::new(x, y, z);
            let v = Vec3::from_array(yup(p.to_array()));
            let t = q.cross(v) * 2.0;
            let got = v + t * w + q.cross(t);
            assert!((got - Vec3::from_array(want)).len() < 1e-9, "{rx},{ry},{rz}: {got:?} {want:?}");
        }
    }

    #[test]
    fn clip_samples_cover_keys_and_frames() {
        let clip: Clip = serde_json::from_str(r#"{"tracks":{"b":[[0,0,0,0],[0.05,1,0,0]]}}"#).unwrap();
        let times = sample_times(&clip).unwrap();
        assert_eq!(times.len(), 3);
        assert!((times[2] - 0.05).abs() < 1e-12);
    }
}
