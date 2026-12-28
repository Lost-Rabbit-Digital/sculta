//! Rigged `.glb` export: the scene's meshes, a skeleton, skin weights and animation clips, so a
//! model posed with [`crate::rig`] reaches a game engine without a trip through Blender.
//!
//! Opt-in only. The ordinary export is untouched and stays the unskinned rest pose.
//!
//! Joints carry no rest rotation: each sits at its bone's `head` on the model's own axes, so a
//! clip rotation is written as authored and the export moves exactly like the posed preview.
//! A bone with `orient` is the exception: its joint rests with +Y from `head` to `tail`, and
//! everything written in joint space is converted so the motion stays the same.

use crate::export_opts::{patch_glb_json, prepare_part};
use crate::instancing::{GlbSceneOptions, SceneExportNode, Trs};
use crate::math::Vec3;
use crate::mesh::PolyMesh;
use crate::rig::{Bone, Clip, Rig};
use crate::rig_join::{join_parts, unwrap_together, GameReady, PartOrder};
use crate::{rig_import, rig_morph};
use crate::bone_names::BoneNames;
use crate::scene::{Scene, SceneError};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

/// Clip samples per second, matching `tools/lrd/rig_model.py`.
const FPS: f64 = 30.0;
/// Longest clip that is written, so a stray key time cannot allocate without bound.
const MAX_CLIP_SECONDS: f64 = 600.0;
/// Largest turn between two samples of a rotation channel.
const MAX_STEP_DEGREES: f64 = 90.0;
/// Most samples in one clip.
const MAX_SAMPLES: usize = 200_000;

/// A rigged export and what the caller should know about it.
pub struct RiggedGlb {
    pub bytes: Vec<u8>,
    /// Parts with no `bind`, written as ordinary static meshes.
    pub unbound: Vec<String>,
    pub bones: usize,
    pub clips: usize,
    /// Markers written as children of a bone.
    pub attachments: usize,
}

/// Gives the parts of an export their UVs.
pub type Unwrap<'a> = &'a mut dyn FnMut(&mut [(&str, &mut Arc<PolyMesh>)]) -> Result<(), String>;

impl Scene {
    /// Export ALL parts as a Y-up `.glb` skinned to `rig`, with one animation per clip.
    pub fn export_rigged_glb(&self, rig: &Rig) -> Result<RiggedGlb, SceneError> {
        self.export_rigged_glb_with(rig, None)
    }

    /// [`Scene::export_rigged_glb`]; with `game`, all bound parts become one skinned mesh with one
    /// material and one colour atlas. Unbound parts stay separate static meshes.
    pub fn export_rigged_glb_with(&self, rig: &Rig, game: Option<&GameReady>) -> Result<RiggedGlb, SceneError> {
        self.require_unperturbed_session()?;
        if rig.is_empty() {
            return Err(SceneError::OpFailed(
                "no rig: define bones with bone(...) in the script or pass a rig JSON".into(),
            ));
        }
        rig.validate().map_err(SceneError::OpFailed)?;
        if let Some(game) = game {
            game.validate().map_err(SceneError::OpFailed)?;
        }
        rigged(self, rig, game, None).map_err(SceneError::OpFailed)
    }

    /// [`Scene::export_rigged_glb`] with UVs from `unwrap`. It gets every part with its name, in
    /// world space as it is written, and may change the UVs only.
    pub fn export_rigged_glb_unwrapped(&self, rig: &Rig, unwrap: Unwrap<'_>) -> Result<RiggedGlb, SceneError> {
        self.require_unperturbed_session()?;
        if rig.is_empty() {
            return Err(SceneError::OpFailed("no rig: define bones with bone(...) in the script".into()));
        }
        rig.validate().map_err(SceneError::OpFailed)?;
        rigged(self, rig, None, Some(unwrap)).map_err(SceneError::OpFailed)
    }

    /// Write [`Scene::export_rigged_glb`] to `path`, and the rig's spring bones to
    /// `<path>.springs.json`. Returns notes for the caller to show.
    pub fn export_rigged_glb_path(&self, rig: &Rig, path: &Path) -> Result<Vec<String>, SceneError> {
        self.export_rigged_glb_path_with(rig, path, None)
    }

    /// [`Scene::export_rigged_glb_path`] with the options of [`Scene::export_rigged_glb_with`].
    pub fn export_rigged_glb_path_with(
        &self,
        rig: &Rig,
        path: &Path,
        game: Option<&GameReady>,
    ) -> Result<Vec<String>, SceneError> {
        let out = self.export_rigged_glb_with(rig, game)?;
        self.write_rigged(rig, path, &out, game)
    }

    /// [`Scene::export_rigged_glb_path_with`] with the bones named as `names` says. A part whose
    /// name a renamed bone takes gets `_mesh` added, since engines would rename one of the two.
    pub fn export_rigged_glb_path_named(
        &self,
        rig: &Rig,
        path: &Path,
        game: Option<&GameReady>,
        names: &BoneNames,
    ) -> Result<Vec<String>, SceneError> {
        rig.validate().map_err(SceneError::OpFailed)?;
        let plan = names.plan(rig).map_err(SceneError::OpFailed)?;
        let (scene, rig) = (plan.scene(self), plan.rig(rig));
        let mut out = scene.export_rigged_glb_with(&rig, game)?;
        let (mut json, bin) = split_glb(&out.bytes).map_err(SceneError::OpFailed)?;
        let mut moved = Vec::new();
        for node in json["nodes"].as_array_mut().into_iter().flatten().filter(|n| !n["mesh"].is_null()) {
            let name = node["name"].as_str().unwrap_or_default().to_string();
            if plan.names.values().any(|bone| *bone == name) {
                node["name"] = json!(format!("{name}_mesh"));
                moved.push(name);
            }
        }
        if !moved.is_empty() {
            out.bytes = join_glb(&out.bytes, json, bin).map_err(SceneError::OpFailed)?;
        }
        let mut notes = scene.write_rigged(&rig, path, &out, game)?;
        notes.extend(plan.notes());
        if !moved.is_empty() {
            notes.push(format!("parts named like a bone, written with _mesh added: {}", moved.join(", ")));
        }
        Ok(notes)
    }

    fn write_rigged(
        &self,
        rig: &Rig,
        path: &Path,
        out: &RiggedGlb,
        game: Option<&GameReady>,
    ) -> Result<Vec<String>, SceneError> {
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
        if out.attachments > 0 {
            notes.push(format!("markers attached to bones: {}", out.attachments));
        }
        if let Some(game) = game {
            notes.push(format!("game-ready: bound parts joined into one mesh, {0}x{0} px atlas", game.atlas_size));
            if !game.roughness_map {
                notes.push(
                    "game-ready: one averaged roughness and metalness for the whole mesh; add the roughness map to keep them per part"
                        .into(),
                );
            }
        }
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
            let mut along = yup(std::array::from_fn(|i| bone.tail[i] - bone.head[i]));
            if rig.has_rest() {
                // In the joint's own axes, which a loaded bone has turned.
                let place = rig.bones.iter().position(|b| b.name == bone.name).map(|i| rig.rest_worlds(k)[i]);
                if let Some(back) = place.and_then(|m| rig_import::inverse(&m)) {
                    let origin = rig_import::apply(&back, [0.0; 3]);
                    let tip = rig_import::apply(&back, along);
                    along = std::array::from_fn(|i| tip[i] - origin[i]);
                }
            }
            if bone.orient {
                along = [0.0, 1.0, 0.0];
            }
            map.entry("end_axis").or_insert_with(|| end_axis(along).into());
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

fn rigged(
    scene: &Scene,
    rig: &Rig,
    game: Option<&GameReady>,
    unwrap: Option<Unwrap<'_>>,
) -> Result<RiggedGlb, String> {
    // Skinned meshes ignore their node transform, so every vertex is written in world space.
    let mut names: Vec<String> = Vec::new();
    let mut meshes: Vec<Arc<PolyMesh>> = Vec::new();
    for node in scene.placed_nodes() {
        let mut world = node.world_mesh().into_owned();
        rig.drop_end_rings(node.name, &mut world);
        let (prepared, pivot) = prepare_part(&Arc::new(world), &scene.export_settings);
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
    if let Some(missing) = rig.shapes.iter().find(|s| !names.contains(&s.part)) {
        return Err(format!("shape '{}' is for part '{}', which is not in the scene", missing.name, missing.part));
    }
    for (name, mesh) in names.iter().zip(&meshes) {
        rig_morph::check(rig, name, mesh)?;
    }
    // Loaded weights go by vertex, not by place: two vertices in one place may differ.
    let mut loaded: Loaded<'_> = Default::default();
    for (name, mesh) in names.iter().zip(&meshes).filter(|(n, _)| rig.loaded_skins.contains_key(*n)) {
        loaded.insert(name, rig.mesh_skin_weights(name, mesh));
    }
    let classes: std::collections::HashMap<&str, Vec<u32>> = names
        .iter()
        .filter_map(|n| Some((n.as_str(), rig_morph::weld_classes(rig, n, loaded.get(n.as_str()))?)))
        .collect();
    let separate = meshes.clone();
    if let Some(game) = game {
        let mut bound: Vec<(&str, &mut Arc<PolyMesh>)> = names
            .iter()
            .map(String::as_str)
            .zip(&mut meshes)
            .filter(|(name, _)| rig.bind.contains_key(*name))
            .collect();
        unwrap_together(&mut bound, game)?;
    }
    if let Some(unwrap) = unwrap {
        let mut parts: Vec<(&str, &mut Arc<PolyMesh>)> = names.iter().map(String::as_str).zip(&mut meshes).collect();
        unwrap(&mut parts)?;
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
    if rig.armature.as_ref().is_some_and(|a| (a.metres / unit.meters_per_unit() - 1.0).abs() > 1e-9) {
        return Err("the model's unit changed after load_rig; set the unit before it".into());
    }
    let glb = crate::export::write_grouped_scene_glb(&nodes, unit, options, &Default::default(), &classes)?;
    let k = unit.meters_per_unit();
    let (glb, joined) = match game {
        Some(game) => {
            let taken = |n: &str| names.iter().any(|p| p == n) || rig.bone(n).is_some() || scene.markers().contains_key(n);
            let mut joined = "Character".to_string();
            while taken(&joined) {
                joined.push_str("Mesh");
            }
            let (mut json, mut bin) = split_glb(&glb)?;
            // Smoothed weights cost a pass over the part, so parts are looked up once each.
            let lookups = names
                .iter()
                .zip(&meshes)
                .filter(|(name, _)| rig.bind.contains_key(*name))
                .map(|(name, mesh)| Ok((name.as_str(), part_weights(rig, name, mesh, &names, &meshes)?)))
                .collect::<Result<std::collections::HashMap<_, _>, String>>()?;
            // Vertices keep the order they have as separate parts; the copies that UV seams add
            // come after all of them.
            let mut images = Vec::new();
            let orders: std::collections::HashMap<&str, PartOrder> = names
                .iter()
                .enumerate()
                .filter(|(_, name)| rig.bind.contains_key(*name))
                .map(|(i, name)| {
                    let own = classes.get(name.as_str());
                    let (alone, packed) = (rig_morph::pack(&separate[i], k, own), rig_morph::pack(&meshes[i], k, own));
                    let targets = rig_morph::targets(rig, name, &meshes[i], &packed, k);
                    let mut order = PartOrder::new(&alone, &packed, targets);
                    order.sources = crate::rig_join::sources(&separate[i], &packed, &mut images);
                    order.loaded = loaded.get(name.as_str()).map(|weights| {
                        [(&separate[i], &alone), (&meshes[i], &packed)].map(|(mesh, prims)| {
                            let (mut joints, mut out) = (Vec::new(), Vec::new());
                            for prim in prims {
                                let (j, w) = rig_morph::written_weights(mesh, prim, weights);
                                joints.extend(j);
                                out.extend(w);
                            }
                            (joints, out)
                        })
                    });
                    (name.as_str(), order)
                })
                .collect();
            join_parts(&mut json, &mut bin, &joined, game, &orders, &images, &|part, verts| {
                Ok(lookups.get(part).map(|lookup| vertex_weights(rig, part, lookup, verts, k)))
            })?;
            (join_glb(&glb, json, bin)?, Some(joined))
        }
        None => (glb, None),
    };
    let glb = crate::export_opts::add_glb_provenance(&glb, unit, &[])?;
    let glb = scene.add_markers_glb(glb, true)?;
    let glb = scene.mark_approximate_glb(glb)?;

    let (mut json, mut bin) = split_glb(&glb)?;
    let mut unbound = Vec::new();
    add_skin(rig, &names, &meshes, &loaded, &classes, k, &mut json, &mut bin, &mut unbound)?;
    if let Some(name) = &joined {
        // The joined mesh already carries the weights of its parts.
        let node = json["nodes"]
            .as_array_mut()
            .and_then(|all| all.iter_mut().find(|n| n["name"] == name.as_str() && !n["mesh"].is_null()))
            .ok_or("joined mesh is missing")?;
        node["skin"] = json!(0);
    }
    for (name, mesh) in names.iter().zip(&meshes) {
        let taken = joined.is_some() && rig.bind.contains_key(name);
        if taken || !rig.shapes.iter().any(|s| s.part == *name) {
            continue;
        }
        let packed = rig_morph::pack(mesh, k, classes.get(name.as_str()));
        let targets = rig_morph::targets(rig, name, mesh, &packed, k);
        let counts: Vec<usize> = packed.iter().map(|p| p.positions.len()).collect();
        let slot = json["nodes"].as_array().and_then(|all| {
            all.iter().find(|n| n["name"] == name.as_str() && !n["mesh"].is_null())?["mesh"].as_u64()
        });
        if let Some(slot) = slot {
            rig_morph::write_targets(&mut json, &mut bin, slot as usize, &counts, &targets);
        }
    }
    let attachments = attach_markers(scene, rig, k, &mut json)?;
    let clips = add_clips(rig, k, &mut json, &mut bin)?;
    orient_joints(rig, &mut json, &mut bin)?;
    Ok(RiggedGlb {
        bytes: join_glb(&glb, json, bin)?,
        unbound,
        bones: rig.bones.len(),
        clips,
        attachments,
    })
}

/// Hitbox capsules in Godot terms (Y-up metres): per bone, the offset from the bone head and
/// the capsule axis; plus one upright `body` capsule around every bound vertex, for a
/// `CharacterBody3D`. Both are on the model axes, also for a bone with a rest turn:
/// `tools/lrd/hitboxes.gd` takes that turn out.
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
pub(crate) fn yup(v: [f64; 3]) -> [f64; 3] {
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

pub(crate) fn push(json: &mut Value, key: &str, value: Value) -> usize {
    if !json[key].is_array() {
        json[key] = json!([]);
    }
    let list = json[key].as_array_mut().expect("set above");
    list.push(value);
    list.len() - 1
}

/// Append `data` to the buffer and return the index of a new accessor over it.
pub(crate) fn accessor(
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

pub(crate) fn floats(values: impl IntoIterator<Item = f64>) -> Vec<u8> {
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

type Loaded<'a> = std::collections::HashMap<&'a str, rig_morph::VertexWeights>;

/// Joint node index of bone `i`; joints are appended in rig order starting at `first`.
#[expect(clippy::too_many_arguments, reason = "one call site; the parts of one export")]
fn add_skin(
    rig: &Rig,
    parts: &[String],
    meshes: &[Arc<PolyMesh>],
    loaded: &Loaded<'_>,
    classes: &std::collections::HashMap<&str, Vec<u32>>,
    k: f64,
    json: &mut Value,
    bin: &mut Vec<u8>,
    unbound: &mut Vec<String>,
) -> Result<(), String> {
    let first = json["nodes"].as_array().map_or(0, Vec::len);
    let index_of = |name: &str| rig.bones.iter().position(|b| b.name == name);
    let rested = rig.has_rest().then(|| rig_import::joint_nodes(rig, k)).transpose()?;
    if let Some((nodes, _, _)) = &rested {
        for node in nodes {
            push(json, "nodes", node.clone());
        }
    }
    for bone in rig.bones.iter().filter(|_| rested.is_none()) {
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
    let mut armature = rested.as_ref().map_or(json!({"name": "Skeleton"}), |r| r.1.clone());
    armature["children"] = json!(roots);
    let skeleton = push(json, "nodes", armature);
    push(&mut json["scenes"][0], "nodes", json!(skeleton));

    // Column-major inverse bind matrices: the joints are unrotated, so each is a translation.
    let inverse = rig.bones.iter().flat_map(|b| {
        let h = yup(b.head.map(|v| v * k));
        [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -h[0], -h[1], -h[2], 1.0]
    });
    let inverse = match &rested {
        Some((_, _, binds)) => floats(binds.iter().copied()),
        None => floats(inverse),
    };
    let inverse = accessor(json, bin, &inverse, 5126, rig.bones.len(), "MAT4", None);
    let joints: Vec<usize> = (0..rig.bones.len()).map(|i| first + i).collect();
    let skin = push(
        json,
        "skins",
        json!({"name": "Skeleton", "skeleton": skeleton, "joints": joints, "inverseBindMatrices": inverse}),
    );

    for (name, part_mesh) in parts.iter().zip(meshes) {
        if !rig.bind.contains_key(name) {
            unbound.push(name.clone());
            continue;
        }
        // Part nodes precede the joints; a marker or group node can share the name but has no mesh.
        let node = (0..first)
            .find(|&n| json["nodes"][n]["name"] == name.as_str() && !json["nodes"][n]["mesh"].is_null() && json["nodes"][n]["skin"].is_null());
        // An empty part is not written at all, and a joined one has no node of its own.
        let Some(node) = node else { continue };
        json["nodes"][node]["skin"] = json!(skin);
        let mesh = json["nodes"][node]["mesh"].as_u64().ok_or("mesh node without a mesh")? as usize;
        let prims = json["meshes"][mesh]["primitives"].as_array().map_or(0, Vec::len);
        let packed = loaded.get(name.as_str()).map(|w| (rig_morph::pack(part_mesh, k, classes.get(name.as_str())), w));
        let lookup = match packed {
            Some(_) => None,
            None => Some(part_weights(rig, name, part_mesh, parts, meshes)?),
        };
        for p in 0..prims {
            let attr = &json["meshes"][mesh]["primitives"][p]["attributes"];
            let position = attr["POSITION"].as_u64().ok_or("primitive without POSITION")? as usize;
            let verts = positions(json, bin, position)?;
            let (joints, weights) = match (&lookup, &packed) {
                (Some(lookup), _) => vertex_weights(rig, name, lookup, &verts, k),
                (None, Some((packed, weights))) if packed.get(p).is_some_and(|q| q.positions.len() == verts.len()) => {
                    rig_morph::written_weights(part_mesh, &packed[p], weights)
                }
                _ => return Err(format!("part '{name}' was written with another vertex count than planned")),
            };
            let joint_bytes: Vec<u8> = joints.iter().flat_map(|v| v.to_le_bytes()).collect();
            let weights = weights.into_iter().map(f64::from);
            let j = accessor(json, bin, &joint_bytes, 5123, verts.len(), "VEC4", Some(34962));
            let w = accessor(json, bin, &floats(weights), 5126, verts.len(), "VEC4", Some(34962));
            let attr = &mut json["meshes"][mesh]["primitives"][p]["attributes"];
            attr["JOINTS_0"] = json!(j);
            attr["WEIGHTS_0"] = json!(w);
        }
    }
    Ok(())
}

fn part_weights(
    rig: &Rig,
    name: &str,
    mesh: &PolyMesh,
    parts: &[String],
    meshes: &[Arc<PolyMesh>],
) -> Result<WeightLookup, String> {
    let source = |from: &str| parts.iter().position(|p| p == from).map(|i| (*meshes[i]).clone());
    Ok(WeightLookup::new(rig.part_skin_weights(name, mesh, &source)?, mesh))
}

/// `JOINTS_0` and `WEIGHTS_0` of written (Y-up metre) positions, four influences per vertex.
fn vertex_weights(rig: &Rig, part: &str, lookup: &WeightLookup, verts: &[[f32; 3]], k: f64) -> (Vec<u16>, Vec<f32>) {
    let mut joints = Vec::with_capacity(verts.len() * 4);
    let mut weights = Vec::with_capacity(verts.len() * 4);
    for v in verts {
        let [x, y, z] = v.map(f64::from);
        let model = Vec3::new(x / k, -z / k, y / k);
        let mut j = [0u16; 4];
        let mut w = [0.0f32; 4];
        for (slot, (bone, weight)) in lookup.get(rig, part, model).into_iter().enumerate() {
            // glTF wants joint 0 wherever the weight is zero.
            if weight as f32 > 0.0 {
                j[slot] = bone as u16;
                w[slot] = weight as f32;
            }
        }
        joints.extend(j);
        weights.extend(w);
    }
    (joints, weights)
}

/// Move each marker that names a bone under that bone's joint, where it keeps its place and turn
/// in the rest pose. Joints have no rest rotation, so only the translation changes.
fn attach_markers(scene: &Scene, rig: &Rig, k: f64, json: &mut Value) -> Result<usize, String> {
    let mut count = 0;
    for (name, marker) in scene.markers() {
        let Some(bone) = &marker.bone else { continue };
        if rig.bone(name).is_some() {
            return Err(format!("marker '{name}' has the name of a bone; give it another name"));
        }
        let index = rig
            .bones
            .iter()
            .position(|b| b.name == *bone)
            .ok_or_else(|| format!("marker '{name}' names bone '{bone}', which is not in the rig"))?;
        let joint = json["skins"][0]["joints"][index].as_u64().ok_or("no skin")? as usize;
        let node = json["nodes"]
            .as_array()
            .and_then(|all| all.iter().position(|n| n["name"] == name.as_str() && n["extras"]["sculta_marker"] == true))
            .ok_or("marker node is missing")?;
        if rig.has_rest() {
            let turn = marker.rot_deg;
            let world = rig_import::to_gltf(&Vec3::euler_xyz_deg_matrix(turn.x, turn.y, turn.z), marker.at.to_array(), k);
            let joint = rig_import::inverse(&rig.rest_worlds(k)[index]).ok_or("a bone has no size")?;
            let (t, q, s) = rig_import::decompose(&rig_import::mul(&joint, &world));
            json["nodes"][node]["translation"] = json!(t.map(|v| v as f32));
            json["nodes"][node]["rotation"] = json!(q.map(|v| v as f32));
            if s.iter().any(|v| (v - 1.0).abs() > 1e-6) {
                json["nodes"][node]["scale"] = json!(s.map(|v| v as f32));
            }
        }
        let (at, head) = (marker.at.to_array(), rig.bones[index].head);
        let local = yup(std::array::from_fn(|i| (at[i] - head[i]) * k));
        if !rig.has_rest() {
            json["nodes"][node]["translation"] = json!(local.map(|v| v as f32));
        }
        if let Some(roots) = json["scenes"][0]["nodes"].as_array_mut() {
            roots.retain(|n| *n != node);
        }
        push(&mut json["nodes"][joint], "children", json!(node));
        count += 1;
    }
    Ok(count)
}

/// Per-vertex weights of a part's mesh, found again from the written (f32) positions. Smoothed
/// weights depend on the mesh, not just the point, so they are computed once per part.
struct WeightLookup {
    cells: std::collections::HashMap<[i64; 3], Vec<(Vec3, usize)>>,
    weights: Vec<Vec<(usize, f64)>>,
}

impl WeightLookup {
    const CELL: f64 = 1e-4;

    fn new(weights: Vec<Vec<(usize, f64)>>, mesh: &PolyMesh) -> Self {
        let mut cells: std::collections::HashMap<[i64; 3], Vec<(Vec3, usize)>> = std::collections::HashMap::new();
        for (i, &v) in mesh.verts.iter().enumerate() {
            cells.entry(Self::key(v)).or_default().push((v, i));
        }
        Self { cells, weights }
    }

    fn key(v: Vec3) -> [i64; 3] {
        [v.x, v.y, v.z].map(|c| (c / Self::CELL).floor() as i64)
    }

    fn get(&self, rig: &Rig, part: &str, p: Vec3) -> Vec<(usize, f64)> {
        let k = Self::key(p);
        let mut best: Option<(f64, usize)> = None;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for &(v, i) in self.cells.get(&[k[0] + dx, k[1] + dy, k[2] + dz]).into_iter().flatten() {
                        let d = (v - p).len_sq();
                        if best.is_none_or(|b| d < b.0) {
                            best = Some((d, i));
                        }
                    }
                }
            }
        }
        match best {
            Some((_, i)) => self.weights[i].clone(),
            None => rig.skin_weights(part, p),
        }
    }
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
    // A fast spin (`spin`, or keys far apart in angle) gets extra samples so no step turns more
    // than MAX_STEP_DEGREES: quaternion keys take the short way, and a step near 180 degrees
    // would play backwards.
    for keys in clip.tracks.values() {
        let mut keys: Vec<&Vec<f64>> = keys.iter().filter(|k| k.len() >= 4).collect();
        keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for pair in keys.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let turn = (1..4).map(|i| (b[i] - a[i]).abs()).fold(0.0, f64::max);
            let steps = (turn / MAX_STEP_DEGREES).ceil();
            if steps > 1.0 && b[0] > a[0] {
                if !steps.is_finite() || times.len() as f64 + steps > MAX_SAMPLES as f64 {
                    return Err(format!("rig: a clip turns too fast to export (over {MAX_SAMPLES} samples)"));
                }
                let n = steps as usize;
                times.extend((1..n).map(|i| a[0] + (b[0] - a[0]) * i as f64 / n as f64));
            }
        }
    }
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

/// Pose values of bone `i` as the local translation and rotation of a joint that has a rest
/// transform of its own.
fn local_motion(rig: &Rig, worlds: &[rig_import::Mat4], i: usize, v: &[f64; 6], k: f64) -> ([f64; 3], [f64; 4]) {
    let bone = &rig.bones[i];
    let turn = Vec3::euler_xyz_deg_matrix(v[0], v[1], v[2]);
    let head = Vec3::from_array(bone.head);
    let shift = head + Vec3::new(v[3], v[4], v[5]) - head.mul_mat3(&turn);
    let motion = rig_import::to_gltf(&turn, shift.to_array(), k);
    let parent = rig.bones.iter().position(|b| b.name == bone.parent).map_or(rig.armature_world(), |p| worlds[p]);
    // `joint_nodes` has refused bones without size.
    let back = rig_import::inverse(&parent).unwrap_or(parent);
    let (t, q, _) = rig_import::decompose(&rig_import::mul(&back, &rig_import::mul(&motion, &worlds[i])));
    (t, q)
}

/// Rest turn of a joint as `[x, y, z, w]`: the shortest one that takes +Y onto head -> tail for a
/// bone with `orient`, none otherwise.
fn aim(bone: &Bone) -> [f64; 4] {
    if !bone.orient {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let [x, y, z] = Vec3::from_array(yup(std::array::from_fn(|i| bone.tail[i] - bone.head[i]))).normalized().to_array();
    let q = [z, 0.0, -x, 1.0 + y];
    let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    // Straight down has no shortest way: half a turn about X.
    if len < 1e-9 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    q.map(|v| v / len)
}

/// Quaternion product `a * b`.
fn times(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

fn conjugate(q: [f64; 4]) -> [f64; 4] {
    [-q[0], -q[1], -q[2], q[3]]
}

fn turn(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let p = times(times(q, [v[0], v[1], v[2], 0.0]), conjugate(q));
    [p[0], p[1], p[2]]
}

/// Move a node from the unturned space of its parent joint into the turned one (`parent`), and
/// give it its own rest turn (`own`).
fn turn_node(node: &mut Value, parent: [f64; 4], own: [f64; 4]) {
    let back = conjugate(parent);
    if let Some(at) = node.get("translation").cloned() {
        let at = std::array::from_fn(|i| at[i].as_f64().unwrap_or(0.0));
        node["translation"] = json!(turn(back, at).map(|v| v as f32));
    }
    let rest = node.get("rotation").map_or([0.0, 0.0, 0.0, 1.0], |r| {
        std::array::from_fn(|i| r[i].as_f64().unwrap_or(0.0))
    });
    let rest = times(times(back, rest), own);
    if rest != [0.0, 0.0, 0.0, 1.0] {
        node["rotation"] = json!(rest.map(|v| v as f32));
    }
}

/// Rewrite the float accessor `index` element by element (one this crate wrote: tightly packed).
fn rewrite<const N: usize>(json: &Value, bin: &mut [u8], index: &Value, change: impl Fn(usize, [f64; N]) -> [f64; N]) -> Result<(), String> {
    let bad = || "malformed joint accessor".to_string();
    let acc = &json["accessors"][index.as_u64().ok_or_else(bad)? as usize];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or_else(bad)? as usize];
    let at = view["byteOffset"].as_u64().ok_or_else(bad)? as usize;
    let len = view["byteLength"].as_u64().ok_or_else(bad)? as usize;
    for (n, element) in bin.get_mut(at..at + len).ok_or_else(bad)?.chunks_exact_mut(N * 4).enumerate() {
        let old = std::array::from_fn(|i| {
            f64::from(f32::from_le_bytes([element[i * 4], element[i * 4 + 1], element[i * 4 + 2], element[i * 4 + 3]]))
        });
        element.copy_from_slice(&floats(change(n, old)));
    }
    Ok(())
}

/// Give the joints of bones with `orient` their rest turn. The export so far has every script
/// joint on the model axes; this converts the joint nodes, the nodes hanging from them, the
/// inverse bind matrices and the clip keys, so each vertex moves as before.
fn orient_joints(rig: &Rig, json: &mut Value, bin: &mut [u8]) -> Result<(), String> {
    if !rig.bones.iter().any(|b| b.orient) {
        return Ok(());
    }
    let turns: Vec<[f64; 4]> = rig.bones.iter().map(aim).collect();
    let parents: Vec<[f64; 4]> = rig
        .bones
        .iter()
        .map(|b| rig.bone(&b.parent).map_or([0.0, 0.0, 0.0, 1.0], aim))
        .collect();
    let joints: Vec<u64> = json["skins"][0]["joints"].as_array().ok_or("no skin")?.iter().filter_map(Value::as_u64).collect();
    let joint_of = |node: &Value| joints.iter().position(|j| node.as_u64() == Some(*j));
    for (i, &joint) in joints.iter().enumerate() {
        turn_node(&mut json["nodes"][joint as usize], parents[i], turns[i]);
        // Markers: they keep their place and turn in the rest pose.
        let children = json["nodes"][joint as usize]["children"].as_array().cloned().unwrap_or_default();
        for child in children.iter().filter(|c| joint_of(c).is_none()) {
            let child = child.as_u64().ok_or("bad child node")? as usize;
            turn_node(&mut json["nodes"][child], turns[i], [0.0, 0.0, 0.0, 1.0]);
        }
    }
    rewrite(json, bin, &json["skins"][0]["inverseBindMatrices"], |n, m: [f64; 16]| {
        let mut out = m;
        // Column-major: turning every column is the inverse rest turn times the matrix.
        let back = conjugate(turns[n]);
        for c in 0..4 {
            let v = turn(back, [m[c * 4], m[c * 4 + 1], m[c * 4 + 2]]);
            out[c * 4..c * 4 + 3].copy_from_slice(&v);
        }
        out
    })?;
    for animation in json["animations"].as_array().into_iter().flatten() {
        for channel in animation["channels"].as_array().into_iter().flatten() {
            let Some(i) = joint_of(&channel["target"]["node"]) else { continue };
            let output = &animation["samplers"][channel["sampler"].as_u64().ok_or("channel without sampler")? as usize]["output"];
            let back = conjugate(parents[i]);
            match channel["target"]["path"].as_str() {
                Some("rotation") => rewrite(json, bin, output, |_, q| times(times(back, q), turns[i]))?,
                Some("translation") => rewrite(json, bin, output, |_, v| turn(back, v))?,
                _ => {}
            }
        }
    }
    Ok(())
}

/// Channels of a loaded clip as the file had them, for bones without keys of their own.
fn add_loaded(
    rig: &Rig,
    clip: &Clip,
    skeleton_start: usize,
    json: &mut Value,
    bin: &mut Vec<u8>,
    samplers: &mut Vec<Value>,
    channels: &mut Vec<Value>,
) {
    let mut inputs: std::collections::HashMap<Vec<u32>, usize> = std::collections::HashMap::new();
    for (i, bone) in rig.bones.iter().enumerate() {
        if clip.tracks.get(&bone.name).is_some_and(|k| !k.is_empty()) {
            continue;
        }
        for channel in clip.loaded.get(&bone.name).into_iter().flatten() {
            let wide = |v: &[f32]| floats(v.iter().map(|v| f64::from(*v)));
            let input = *inputs.entry(channel.times.iter().map(|t| t.to_bits()).collect()).or_insert_with(|| {
                let index = accessor(json, bin, &wide(&channel.times), 5126, channel.times.len(), "SCALAR", None);
                json["accessors"][index]["min"] = json!([channel.times[0]]);
                json["accessors"][index]["max"] = json!([channel.times[channel.times.len() - 1]]);
                index
            });
            let (kind, width) = if channel.path == "rotation" { ("VEC4", 4) } else { ("VEC3", 3) };
            let output = accessor(json, bin, &wide(&channel.values), 5126, channel.values.len() / width, kind, None);
            channels.push(json!({"sampler": samplers.len(), "target": {"node": skeleton_start + i, "path": channel.path}}));
            samplers.push(json!({"input": input, "output": output, "interpolation": channel.interpolation}));
        }
    }
}

fn add_clips(rig: &Rig, k: f64, json: &mut Value, bin: &mut Vec<u8>) -> Result<usize, String> {
    let skeleton_start = json["skins"][0]["joints"][0].as_u64().ok_or("no skin")? as usize;
    let rested = rig.has_rest().then(|| rig.rest_worlds(k));
    let mut written = 0;
    for (name, clip) in &rig.anims {
        if clip.is_empty() {
            continue;
        }
        let mut samplers = Vec::new();
        let mut channels = Vec::new();
        add_loaded(rig, clip, skeleton_start, json, bin, &mut samplers, &mut channels);
        if clip.tracks.values().all(Vec::is_empty) && clip.shapes.values().all(Vec::is_empty) {
            push(json, "animations", json!({"name": name, "samplers": samplers, "channels": channels}));
            written += 1;
            continue;
        }
        let times = sample_times(clip)?;
        let poses: Vec<_> = times.iter().map(|&t| Rig::sample(clip, t)).collect();
        let input = accessor(json, bin, &floats(times.iter().copied()), 5126, times.len(), "SCALAR", None);
        json["accessors"][input]["min"] = json!([times[0] as f32]);
        json["accessors"][input]["max"] = json!([times[times.len() - 1] as f32]);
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
                    let mut q = match &rested {
                        Some(worlds) => local_motion(rig, worlds, i, v, k).1,
                        None => quaternion(v[0], v[1], v[2]),
                    };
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
                    if let Some(worlds) = &rested {
                        return local_motion(rig, worlds, i, v, k).0;
                    }
                    let offset = yup([v[3] * k, v[4] * k, v[5] * k]);
                    std::array::from_fn::<f64, 3, _>(|i| rest[i] + offset[i])
                });
                channel(json, bin, "translation", "VEC3", floats(moved));
            }
        }
        rig_morph::weight_channels(clip, json, bin, &mut samplers, &mut channels);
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

    #[test]
    fn fast_spins_are_sampled_finer_than_a_quarter_turn() {
        // 3000 rpm for 0.1 s: 1800 degrees, 600 a frame at 30 fps.
        let clip: Clip = serde_json::from_str(r#"{"tracks":{"b":[[0,0,0,0],[0.1,0,0,1800]]}}"#).unwrap();
        let times = sample_times(&clip).unwrap();
        let mut previous = 0.0;
        for &t in &times[1..] {
            let step = 1800.0 * (t - previous) / 0.1;
            assert!(step <= MAX_STEP_DEGREES + 1e-6, "{step} degrees between {previous} and {t}");
            previous = t;
        }
        let silly: Clip = serde_json::from_str(r#"{"tracks":{"b":[[0,0,0,0],[1,0,0,1e12]]}}"#).unwrap();
        assert!(sample_times(&silly).is_err());
    }
}
