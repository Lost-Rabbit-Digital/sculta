//! Parts of a rigged scene, written onto the joints of a [`Skeleton`]: rigid meshes under them, one
//! skinned mesh for what bends, and the clips.

use crate::atlas;
use crate::check::{check, Checks};
use crate::clips::{self, Bone, Clip, Path};
use crate::glb::{index, read, split, Writer};
use crate::hidden::{drop_hidden, Hidden};
use crate::bake::{bake, Part, TextureReport, Textures, ZoneMap};
use crate::math::{apply, cross, determinant, distance, dot, inverse, mul, sub, Mat4, Trs, IDENTITY};
use crate::skeleton::{check_names, Skeleton};
use sculta_core::{Scene, MAX_ATLAS_SIZE};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// A script bone further from its joint than this is reported, in metres.
const MOVED: f64 = 1e-4;
/// UV units per metre of the detail textures in UV set 1.
const DETAIL_PER_METRE: f64 = 1.0;
/// UV set 2 everywhere: outside 0..1 the weapon material draws no decal.
const NO_DECAL: [f32; 2] = [2.0, 2.0];
/// Name of the mesh node that bends.
const SKIN: &str = "skin";

#[derive(Debug, Clone)]
pub struct Options {
    /// Name of the one material; not used with `own_uvs`.
    pub material: String,
    /// Joint whose mesh node is named `body`. The others are named `mesh_<joint>`.
    pub body: Option<String>,
    /// Side of the texture the atlas is laid out for, in pixels; sets the gap between islands.
    pub atlas_size: u32,
    /// Bake the textures too. Every material must be named after a zone then.
    pub textures: bool,
    /// Drop faces that cannot be seen, and turn faces that only show their back.
    pub drop_hidden: bool,
    /// Zones for materials of other names, when textures are baked.
    pub zones: ZoneMap,
    /// Put all parts into the skinned mesh, also those that follow one joint.
    pub one_mesh: bool,
    /// Keep the UVs and materials of the parts instead of laying out an atlas for one material.
    pub own_uvs: bool,
    /// Write every part as a mesh node of its own, named after the part, so that a game can hide it.
    pub part_meshes: bool,
    /// With `own_uvs`, keep the images of the materials inside the file, for viewers.
    pub images: bool,
    /// Clips that repeat.
    pub loops: Vec<String>,
    /// The `layers` of the clip file. Without them, each clip is started by an event of its name.
    pub layers: Option<Value>,
}

impl Default for Options {
    fn default() -> Self {
        Self { material: "m_weapon".into(), body: None, atlas_size: MAX_ATLAS_SIZE, textures: false, drop_hidden: false, zones: ZoneMap::new(), one_mesh: false, own_uvs: false, part_meshes: false, images: false, loops: Vec::new(), layers: None }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MeshReport {
    /// The joint it hangs from; none for the skinned mesh.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joint: Option<String>,
    pub node: String,
    /// Joints that move it.
    pub bones: usize,
    pub triangles: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipReport {
    pub name: String,
    pub seconds: f64,
    /// Most keys of one joint.
    pub keys: usize,
    /// Joints that it moves.
    pub joints: usize,
    pub loops: bool,
}

/// A bone or marker of the script that is not where the skeleton has it. The skeleton wins.
#[derive(Debug, Clone, Serialize)]
pub struct Moved {
    pub joint: String,
    pub metres: f64,
}

/// How the parts lie in the atlas, UV set 0.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AtlasReport {
    /// Share of the texture that the model uses.
    pub fill: f64,
    pub islands: usize,
    /// Pieces that lie on the patch of an equal piece.
    pub shared_copies: usize,
    pub pixels_per_metre: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    /// Joints written, with the added ones.
    pub joints: usize,
    /// Bones and markers of the script that the skeleton lacks.
    pub added_joints: Vec<String>,
    pub moved: Vec<Moved>,
    pub meshes: Vec<MeshReport>,
    /// None if the parts keep their own UVs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atlas: Option<AtlasReport>,
    pub checks: Checks,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub textures: Option<TextureReport>,
    pub clips: Vec<ClipReport>,
    /// Shapes (morph targets) of the script; the game's models have none.
    pub shapes_left_out: usize,
    /// What was done about faces that cannot be seen.
    pub hidden: Option<Hidden>,
}

#[derive(Debug, Clone)]
pub struct Export {
    pub glb: Vec<u8>,
    pub textures: Option<Textures>,
    /// HellForge's `animations` file, if the script has clips.
    pub animations: Option<String>,
    pub report: Report,
}

/// Write the parts of `scene` onto the joints of `skeleton`. Joints keep their exact transform, and
/// every part stays where the script puts it. A part on one joint hangs there as a rigid mesh; the
/// parts that bend become one skinned mesh. Clips move the joints as they move the script's bones.
pub fn export(scene: &Scene, skeleton: &Skeleton, options: &Options) -> Result<Export, String> {
    if options.own_uvs && options.textures {
        return Err("textures are baked onto the atlas that the export lays out, so not onto UVs of your own".into());
    }
    if options.images && !options.own_uvs {
        return Err("images stay with the UVs they were made for, so keep the parts' own UVs too".into());
    }
    if options.part_meshes && options.one_mesh {
        return Err("either every part is a mesh of its own, or all are one mesh".into());
    }
    let mut seen;
    let mut hidden = None;
    let scene = if options.drop_hidden {
        seen = scene.clone();
        hidden = Some(drop_hidden(&mut seen)?);
        &seen
    } else {
        scene
    };
    let mut report = Report { checks: check(scene), hidden, ..Report::default() };
    let mut laid = Vec::new();
    let metres = scene.unit.meters_per_unit();
    let rigged = if options.own_uvs {
        scene.export_rigged_glb(&scene.rig)
    } else {
        scene.export_rigged_glb_unwrapped(&scene.rig, &mut |parts| {
            let (atlas, own_patch) = atlas::unwrap(parts, options.atlas_size, metres)?;
            report.atlas = Some(atlas);
            if options.textures {
                laid = parts.iter().zip(own_patch).map(|((name, mesh), own)| (name.to_string(), Arc::clone(mesh), own)).collect();
            }
            Ok(())
        })
    }
    .map_err(|e| e.to_string())?;
    if !rigged.unbound.is_empty() {
        return Err(format!("bind these parts to a joint, or they get lost: {}", rigged.unbound.join(", ")));
    }
    let shapes: BTreeSet<&str> = scene.rig.shapes.iter().map(|s| s.name.as_str()).collect();
    report.shapes_left_out = shapes.len();
    let (json, bin) = split(&rigged.bytes)?;

    let mut skeleton = skeleton.clone();
    let bones = add_joints(scene, &json, &mut skeleton, &mut report)?;
    report.joints = skeleton.joints.len();
    if let Some(body) = options.body.as_deref().filter(|b| skeleton.find(b).is_none()) {
        return Err(format!("the skeleton has no joint '{body}' for the body"));
    }

    let mut writer = Writer::default();
    let mut nodes: Vec<Map<String, Value>> = skeleton.joints.iter().map(|j| joint_node(&j.name, &j.local)).collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, j) in skeleton.joints.iter().enumerate() {
        if let Some(p) = j.parent {
            children[p].push(i);
        }
    }
    let mut top: Vec<usize> = (0..skeleton.joints.len()).filter(|&i| skeleton.joints[i].parent.is_none()).collect();
    let (mut meshes, mut skins) = (Vec::new(), Vec::new());
    let model = Model::read(&json, bin, &skeleton, options)?;
    for ((joint, part), primitives) in &model.meshes {
        let mut node = Map::new();
        let (made, world, bones) = match *joint {
            Some(joint) => {
                let name = &skeleton.joints[joint].name;
                children[joint].push(nodes.len());
                let body = options.body.as_ref() == Some(name);
                (if body { "body".into() } else { format!("mesh_{name}") }, skeleton.joints[joint].world, vec![joint])
            }
            None => {
                top.push(nodes.len());
                node.insert("skin".into(), json!(skins.len()));
                (SKIN.to_string(), IDENTITY, model.skin_joints(primitives))
            }
        };
        let name = part.clone().unwrap_or(made);
        if joint.is_none() {
            skins.push(skin(&bones, &skeleton, &mut writer)?);
        }
        let written = primitives.iter().map(|(&material, triangles)| {
            let mut out = primitive(&model.corners, triangles, &world, joint.is_none().then_some(&bones), &mut writer)?;
            out["material"] = json!(material);
            Some(out)
        });
        let written: Vec<Value> =
            written.collect::<Option<_>>().ok_or_else(|| format!("a joint flattens '{name}', so it cannot hang there"))?;
        report.meshes.push(MeshReport {
            joint: joint.map(|j| skeleton.joints[j].name.clone()),
            node: name.clone(),
            bones: bones.len(),
            triangles: primitives.values().map(Vec::len).sum(),
        });
        node.insert("name".into(), json!(name));
        node.insert("mesh".into(), json!(meshes.len()));
        nodes.push(node);
        meshes.push(json!({"name": name, "primitives": written}));
    }
    for (node, below) in nodes.iter_mut().zip(children).filter(|(_, below)| !below.is_empty()) {
        node.insert("children".into(), json!(below));
    }
    check_names(nodes.iter().filter_map(|n| n["name"].as_str()))?;

    let clips = clips::clips(&json, bin, &bones, &skeleton)?;
    let mut animations = None;
    if !clips.is_empty() {
        animations = Some(clips::file(&clips, &skeleton, &options.loops, options.layers.as_ref())?);
    }
    report.clips = clips.iter().map(|c| clip_report(c, options)).collect();

    let mut images = Images::default();
    let materials: Vec<Value> = model
        .materials
        .iter()
        .map(|name| if options.images { images.material(&json, bin, name, &mut writer) } else { json!({"name": name}) })
        .collect();
    let mut file = json!({
        "asset": {"version": "2.0", "generator": "sculta-hellforge"},
        "scene": 0,
        "scenes": [{"nodes": top}],
        "nodes": nodes,
        "meshes": meshes,
        "materials": materials,
    });
    if !images.textures.is_empty() {
        file["images"] = json!(images.images);
        file["textures"] = json!(images.textures);
        file["samplers"] = json.get("samplers").cloned().unwrap_or_else(|| json!([]));
    }
    if !skins.is_empty() {
        file["skins"] = json!(skins);
    }
    if !clips.is_empty() {
        file["animations"] = clips.iter().map(|c| animation(c, &mut writer)).collect();
    }
    let glb = writer.finish(file)?;

    let mut textures = None;
    if options.textures {
        let bones = |part: &str| scene.rig.bind.get(part).map_or(String::new(), |b| b.bones().join("+"));
        let bound: Vec<String> = laid.iter().map(|(name, ..)| bones(name)).collect();
        let parts: Vec<Part> = laid
            .iter()
            .zip(&bound)
            .map(|((name, mesh, own_patch), joint)| Part { name, mesh, own_patch, joint })
            .collect();
        let (images, spread) = bake(&parts, options.atlas_size, metres, &options.zones)?;
        textures = Some(images);
        report.textures = Some(spread);
    }
    Ok(Export { glb, textures, animations, report })
}

fn clip_report(clip: &Clip, options: &Options) -> ClipReport {
    ClipReport {
        name: clip.name.clone(),
        seconds: f64::from(clip.length) / 1000.0,
        keys: clip.tracks.iter().map(|t| t.keys.len()).max().unwrap_or(0),
        joints: clip.joints().len(),
        loops: options.loops.contains(&clip.name),
    }
}

/// A clip as a glTF animation. Joints are the first nodes of the file, in their order.
fn animation(clip: &Clip, writer: &mut Writer) -> Value {
    let mut inputs: HashMap<Vec<u32>, usize> = HashMap::new();
    let (mut samplers, mut channels) = (Vec::new(), Vec::new());
    for track in &clip.tracks {
        let times: Vec<u32> = track.keys.iter().map(|k| k.0).collect();
        let input = *inputs.entry(times).or_insert_with_key(|times| {
            writer.numbers(&times.iter().map(|ms| [(f64::from(*ms) / 1000.0) as f32]).collect::<Vec<_>>())
        });
        let values = track.keys.iter().map(|k| k.1.map(|v| v as f32));
        let output = if track.path == Path::Rotation {
            writer.numbers(&values.collect::<Vec<_>>())
        } else {
            writer.numbers(&values.map(|[x, y, z, _]| [x, y, z]).collect::<Vec<_>>())
        };
        channels.push(json!({"sampler": samplers.len(), "target": {"node": track.joint, "path": track.path.gltf()}}));
        samplers.push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
    }
    json!({"name": clip.name, "samplers": samplers, "channels": channels})
}

fn skin(joints: &[usize], skeleton: &Skeleton, writer: &mut Writer) -> Result<Value, String> {
    let mut binds = Vec::with_capacity(joints.len());
    for &j in joints {
        let back = inverse(&skeleton.joints[j].world)
            .ok_or_else(|| format!("joint '{}' is flat, so nothing can bend with it", skeleton.joints[j].name))?;
        // Column by column.
        binds.push(std::array::from_fn::<f32, 16, _>(|i| back[i % 4][i / 4] as f32));
    }
    Ok(json!({"joints": joints, "inverseBindMatrices": writer.numbers(&binds)}))
}

fn joint_node(name: &str, local: &Trs) -> Map<String, Value> {
    let mut node = Map::from_iter([("name".to_string(), json!(name))]);
    let rest = Trs::IDENTITY;
    for (key, value, plain) in [
        ("translation", json!(local.t), local.t == rest.t),
        ("rotation", json!(local.r), local.r == rest.r),
        ("scale", json!(local.s), local.s == rest.s),
    ] {
        if !plain {
            node.insert(key.into(), value);
        }
    }
    node
}

/// Compare the script's bones and markers with the skeleton, and add those that it lacks. Returns
/// the joints of the rigged model.
fn add_joints(scene: &Scene, json: &Value, skeleton: &mut Skeleton, report: &mut Report) -> Result<Vec<Bone>, String> {
    let nodes = json["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    let base = (!skeleton.joints.is_empty()).then_some(0).filter(|_| skeleton.own.is_some());
    let mut open: Vec<(usize, Option<usize>, Option<usize>)> = json["scenes"][0]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(index)
        .rev()
        .map(|i| (i, None, base))
        .collect();
    let mut bones: Vec<Bone> = Vec::new();
    let mut worlds: Vec<Mat4> = Vec::new();
    while let Some((i, above, parent)) = open.pop() {
        let node = nodes.get(i).ok_or("the rigged model names a child that it lacks")?;
        if !node["mesh"].is_null() {
            continue;
        }
        let name = node["name"].as_str().unwrap_or_default();
        let rest = node_trs(node).ok_or_else(|| format!("'{name}' of the loaded skeleton is sheared"))?;
        let world = mul(&above.map_or(IDENTITY, |a| worlds[a]), &rest.matrix());
        let at = |m: &Mat4| apply(m, [0.0; 3]);
        let joint = match skeleton.find(name) {
            Some(known) if skeleton.own.is_none() => {
                let metres = distance(at(&world), at(&skeleton.joints[known].world));
                if metres > MOVED {
                    report.moved.push(Moved { joint: name.into(), metres });
                }
                Some(known)
            }
            Some(_) => return Err(format!("two joints would have the name '{name}'")),
            // The node that the exporter hangs all bones from.
            None if scene.rig.bone(name).is_none() && !scene.markers().contains_key(name) => None,
            None => {
                if parent.is_none() && skeleton.own.is_none() {
                    return Err(format!("'{name}' is not in the skeleton; give it a parent bone, so that it can be added"));
                }
                let size = skeleton.own.unwrap_or(1.0);
                let place = mul(&world, &Trs { s: [size; 3], ..Trs::IDENTITY }.matrix());
                let local = inverse(&parent.map_or(IDENTITY, |p| skeleton.joints[p].world))
                    .and_then(|back| Trs::from_matrix(&mul(&back, &place)))
                    .ok_or_else(|| {
                        format!(
                            "'{name}' would be sheared under '{}', which is turned and scaled unevenly; choose another parent",
                            parent.map_or("the model", |p| skeleton.joints[p].name.as_str())
                        )
                    })?;
                if skeleton.own.is_none() {
                    report.added_joints.push(name.into());
                }
                Some(skeleton.push(name, parent, local.tidy()))
            }
        };
        let below = joint.or(parent);
        let children = node["children"].as_array().into_iter().flatten().filter_map(index);
        open.extend(children.collect::<Vec<_>>().into_iter().rev().map(|c| (c, Some(bones.len()), below)));
        bones.push(Bone { node: i, parent: above, joint, rest });
        worlds.push(world);
    }
    Ok(bones)
}

fn node_trs(node: &Value) -> Option<Trs> {
    if let Some(all) = node["matrix"].as_array() {
        // Column by column.
        let m: Mat4 = std::array::from_fn(|r| std::array::from_fn(|c| all.get(c * 4 + r).and_then(Value::as_f64).unwrap_or(0.0)));
        return Trs::from_matrix(&m);
    }
    let mut out = Trs::IDENTITY;
    for (key, to) in [("translation", &mut out.t[..]), ("rotation", &mut out.r[..]), ("scale", &mut out.s[..])] {
        for (to, v) in to.iter_mut().zip(node[key].as_array().into_iter().flatten()) {
            *to = v.as_f64().unwrap_or(*to);
        }
    }
    Some(out)
}

/// A vertex in model space (glTF axes, metres).
#[derive(Clone)]
struct Corner {
    position: [f64; 3],
    normal: [f64; 3],
    uv: [f64; 2],
    /// Joints that move it, and how much.
    pull: Vec<(usize, f64)>,
}

/// Images of the script's materials on their way into the file, each once.
#[derive(Default)]
struct Images {
    images: Vec<Value>,
    textures: Vec<Value>,
    /// Texture of the rigged model -> texture written.
    known: HashMap<usize, usize>,
}

impl Images {
    /// The material of that name with its images copied over.
    fn material(&mut self, json: &Value, bin: &[u8], name: &str, writer: &mut Writer) -> Value {
        let all = json["materials"].as_array();
        let Some(mut out) = all.and_then(|all| all.iter().find(|m| m["name"] == name)).cloned() else {
            return json!({"name": name});
        };
        self.follow(&mut out, json, bin, writer);
        out
    }

    /// Point every texture reference below `v` at its copy.
    fn follow(&mut self, v: &mut Value, json: &Value, bin: &[u8], writer: &mut Writer) {
        let Some(fields) = v.as_object_mut() else { return };
        fields.retain(|key, field| {
            if !key.ends_with("Texture") {
                self.follow(field, json, bin, writer);
                return true;
            }
            let copy = index(&field["index"]).and_then(|t| self.texture(t, json, bin, writer));
            field["index"] = json!(copy);
            copy.is_some()
        });
    }

    fn texture(&mut self, from: usize, json: &Value, bin: &[u8], writer: &mut Writer) -> Option<usize> {
        if let Some(&known) = self.known.get(&from) {
            return Some(known);
        }
        let mut texture = json["textures"][from].clone();
        let mut image = json["images"][index(&texture["source"])?].clone();
        if let Some(view) = index(&image["bufferView"]).map(|v| &json["bufferViews"][v]) {
            let start = index(&view["byteOffset"]).unwrap_or(0);
            let data = bin.get(start..start.checked_add(index(&view["byteLength"])?)?)?;
            image["bufferView"] = json!(writer.bytes(data));
        }
        texture["source"] = json!(self.images.len());
        self.images.push(image);
        self.textures.push(texture);
        self.known.insert(from, self.textures.len() - 1);
        Some(self.textures.len() - 1)
    }
}

/// Triangles of a mesh per material.
type Primitives = BTreeMap<usize, Vec<[usize; 3]>>;

/// The parts, sorted by what moves them.
struct Model {
    corners: Vec<Corner>,
    materials: Vec<String>,
    /// By the joint that moves it (none if it bends over several) and, if each part is a mesh of its
    /// own, the part's name.
    meshes: BTreeMap<(Option<usize>, Option<String>), Primitives>,
}

impl Model {
    fn read(json: &Value, bin: &[u8], skeleton: &Skeleton, options: &Options) -> Result<Self, String> {
        // Joint number of the skin -> joint of the skeleton.
        let joints: Vec<Option<usize>> = json["skins"][0]["joints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| skeleton.find(json["nodes"][index(n)?]["name"].as_str()?))
            .collect();
        let materials = if options.own_uvs { Vec::new() } else { vec![options.material.clone()] };
        let mut out = Self { corners: Vec::new(), materials, meshes: BTreeMap::new() };
        for part in json["nodes"].as_array().into_iter().flatten() {
            let Some(mesh) = index(&part["mesh"]) else { continue };
            let name = part["name"].as_str().unwrap_or_default();
            let first = out.corners.len();
            let mut primitives = Primitives::new();
            for prim in json["meshes"][mesh]["primitives"].as_array().into_iter().flatten() {
                let start = out.corners.len();
                out.read_corners(json, bin, prim, &joints).map_err(|e| format!("part '{name}': {e}"))?;
                let material = if options.own_uvs { out.material(json, prim) } else { 0 };
                let indices = read(json, bin, &prim["indices"])?;
                let triangles = indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]].map(|i| start + i as usize));
                primitives.entry(material).or_default().extend(triangles);
            }
            if primitives.is_empty() {
                continue;
            }
            let owner = |c: &Corner| c.pull.iter().find(|(_, w)| *w > 0.999).map(|(j, _)| *j);
            let owners: BTreeSet<Option<usize>> = out.corners[first..].iter().map(owner).collect();
            // A part whose vertices all follow the same joint hangs there.
            let joint = owners.first().copied().flatten().filter(|_| owners.len() == 1 && !options.one_mesh);
            let mesh = out.meshes.entry((joint, options.part_meshes.then(|| name.to_string()))).or_default();
            for (material, triangles) in primitives {
                mesh.entry(material).or_default().extend(triangles);
            }
        }
        Ok(out)
    }

    fn read_corners(&mut self, json: &Value, bin: &[u8], prim: &Value, joints: &[Option<usize>]) -> Result<(), String> {
        let attributes = &prim["attributes"];
        if attributes["TEXCOORD_0"].is_null() {
            return Err("it has no UVs; give it some, or let the export lay out the atlas".into());
        }
        let get = |name: &str| read(json, bin, &attributes[name]);
        let (position, normal, uv) = (get("POSITION")?, get("NORMAL")?, get("TEXCOORD_0")?);
        let (slots, weights) = (get("JOINTS_0")?, get("WEIGHTS_0")?);
        for v in 0..position.len() / 3 {
            let mut pull = Vec::new();
            for i in (4 * v..4 * v + 4).filter(|&i| weights[i] > 0.0) {
                let joint = joints.get(slots[i] as usize).copied().flatten().ok_or("a vertex follows a joint that is missing")?;
                pull.push((joint, weights[i]));
            }
            self.corners.push(Corner {
                position: std::array::from_fn(|i| position[3 * v + i]),
                normal: std::array::from_fn(|i| normal[3 * v + i]),
                uv: std::array::from_fn(|i| uv[2 * v + i]),
                pull,
            });
        }
        Ok(())
    }

    /// Number of the material of a part's mesh, by its name.
    fn material(&mut self, json: &Value, prim: &Value) -> usize {
        let name = index(&prim["material"]).and_then(|m| json["materials"][m]["name"].as_str()).unwrap_or("default");
        self.materials.iter().position(|m| m == name).unwrap_or_else(|| {
            self.materials.push(name.into());
            self.materials.len() - 1
        })
    }

    /// The joints that move a mesh, in the order of the skeleton.
    fn skin_joints(&self, primitives: &Primitives) -> Vec<usize> {
        let used = primitives.values().flatten().flatten().flat_map(|&c| &self.corners[c].pull);
        used.map(|(joint, _)| *joint).collect::<BTreeSet<_>>().into_iter().collect()
    }
}

/// Write one mesh in the space of `world`. `None` if that flattens space. With `skin`, the joints of
/// a skin, each vertex also gets its weights.
fn primitive(
    corners: &[Corner],
    triangles: &[[usize; 3]],
    world: &Mat4,
    skin: Option<&Vec<usize>>,
    writer: &mut Writer,
) -> Option<Value> {
    let back = inverse(world)?;
    let detail = detail_scales(corners, triangles);
    let mut slots: HashMap<usize, u32> = HashMap::new();
    let (mut positions, mut normals, mut uv0, mut uv1) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut joints, mut weights) = (Vec::new(), Vec::new());
    let mut indices = Vec::with_capacity(triangles.len() * 3);
    let mirrored = determinant(world) < 0.0;
    for t in triangles {
        // glTF shows the triangles of a mirrored node the other way round.
        let t = if mirrored { [t[0], t[2], t[1]] } else { *t };
        for id in t {
            let next = positions.len() as u32;
            indices.push(*slots.entry(id).or_insert_with(|| {
                let c = &corners[id];
                positions.push(apply(&back, c.position).map(|v| v as f32));
                // Normals go by the inverse transpose of `back`, the transpose of `world`.
                let n: [f64; 3] = std::array::from_fn(|i| (0..3).map(|r| world[r][i] * c.normal[r]).sum());
                let len = dot(n, n).sqrt().max(1e-300);
                normals.push(n.map(|v| (v / len) as f32));
                uv0.push(c.uv.map(|v| v as f32));
                uv1.push(c.uv.map(|v| (v * detail[&id]) as f32));
                if let Some(skin) = skin {
                    let (mut slot, mut weight) = ([0_u16; 4], [0.0_f32; 4]);
                    let sum: f64 = c.pull.iter().map(|(_, w)| w).sum();
                    for (i, (joint, w)) in c.pull.iter().enumerate() {
                        slot[i] = skin.binary_search(joint).unwrap_or(0) as u16;
                        weight[i] = (w / sum) as f32;
                    }
                    joints.push(slot);
                    weights.push(weight);
                }
                next
            }));
        }
    }
    let uv2 = vec![NO_DECAL; uv0.len()];
    let mut out = json!({
        "attributes": {
            "POSITION": writer.attribute(&positions),
            "NORMAL": writer.attribute(&normals),
            "TEXCOORD_0": writer.attribute(&uv0),
            "TEXCOORD_1": writer.attribute(&uv1),
            "TEXCOORD_2": writer.attribute(&uv2),
        },
        "indices": writer.indices(&indices),
    });
    if skin.is_some() {
        out["attributes"]["JOINTS_0"] = json!(writer.slots(&joints));
        out["attributes"]["WEIGHTS_0"] = json!(writer.attribute(&weights));
    }
    Some(out)
}

/// Per vertex, the factor that takes UV set 0 to [`DETAIL_PER_METRE`]. All vertices joined by
/// triangles share one, so that no UV island is torn.
fn detail_scales(corners: &[Corner], triangles: &[[usize; 3]]) -> HashMap<usize, f64> {
    fn find(up: &mut HashMap<usize, usize>, mut v: usize) -> usize {
        while let Some(&next) = up.get(&v).filter(|&&next| next != v) {
            let above = up.get(&next).copied().unwrap_or(next);
            up.insert(v, above);
            v = next;
        }
        v
    }
    let mut up: HashMap<usize, usize> = triangles.iter().flatten().map(|c| (*c, *c)).collect();
    for &[a, b, c] in triangles {
        for other in [b, c] {
            let (x, y) = (find(&mut up, a), find(&mut up, other));
            up.insert(y, x);
        }
    }
    let mut areas: HashMap<usize, (f64, f64)> = HashMap::new();
    for t in triangles {
        let [a, b, c] = t.map(|i| &corners[i]);
        let n = cross(sub(b.position, a.position), sub(c.position, a.position));
        let (u, v) = ([b.uv[0] - a.uv[0], b.uv[1] - a.uv[1]], [c.uv[0] - a.uv[0], c.uv[1] - a.uv[1]]);
        let sum = areas.entry(find(&mut up, t[0])).or_default();
        sum.0 += dot(n, n).sqrt();
        sum.1 += (u[0] * v[1] - u[1] * v[0]).abs();
    }
    let ids: Vec<usize> = up.keys().copied().collect();
    ids.into_iter()
        .map(|id| {
            let (surface, chart) = areas.get(&find(&mut up, id)).copied().unwrap_or_default();
            let known = surface > 1e-12 && chart > 1e-14;
            (id, if known { DETAIL_PER_METRE * (surface / chart).sqrt() } else { 1.0 })
        })
        .collect()
}
