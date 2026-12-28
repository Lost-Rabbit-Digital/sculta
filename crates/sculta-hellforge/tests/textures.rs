//! The textures of an export: `base_data` with wear and shadow, and the zone masks.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::Scene;
use sculta_hellforge::{export, Export, Options, Skeleton};
use sculta_lang::{eval_script_typed, Dialect};
use serde_json::Value;
use std::sync::LazyLock;

const SKELETON: &str = r#"{"nodes":[{"name":"root","children":[1]},{"name":"boss","children":[2]},{"name":"bolt","translation":[0,0,0.3]}]}"#;
const BONES: &str = r#"
bone("boss", "", (0, 0, 0), (0, 0, 0.1))
bone("bolt", "boss", (0, 0, 0.3), (0, 0, 0.4))
"#;

/// Export `model`, a script that starts with its line `units(...)`. The post needs a sharper
/// texture than the plain boxes.
fn try_bake(model: &str, textures: bool) -> Result<Export, String> {
    let (units, rest) = model.split_once('\n').unwrap();
    let bones = if units.contains("mm") { BONES.replace("0.3", "300").replace("0.4", "400").replace("0.1", "100") } else { BONES.into() };
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, &format!("{units}{bones}{rest}")).expect("script evaluates");
    let skeleton = Skeleton::read(SKELETON.as_bytes(), None, None).unwrap();
    export(&scene, &skeleton, &Options { atlas_size: if model.contains("post") { 256 } else { 128 }, textures, ..Options::default() })
}

type Pixels = Vec<[u8; 4]>;

struct Baked {
    json: Value,
    bin: Vec<u8>,
    side: usize,
    data: Pixels,
    zones: [Pixels; 2],
    export: Export,
}

fn pixels(png: &[u8]) -> (usize, Pixels) {
    let image = image::load_from_memory(png).unwrap().to_rgba8();
    assert_eq!(image.width(), image.height());
    (image.width() as usize, image.pixels().map(|p| p.0).collect())
}

fn bake(model: &str) -> Baked {
    let export = try_bake(model, true).unwrap();
    let len = u32::from_le_bytes(export.glb[12..16].try_into().unwrap()) as usize;
    let textures = export.textures.as_ref().unwrap();
    let (side, data) = pixels(&textures.base_data);
    let zones = [0, 1].map(|i| {
        let (half, zone) = pixels(&textures.zones[i]);
        assert_eq!(half * 2, side);
        zone
    });
    Baked {
        json: serde_json::from_slice(&export.glb[20..20 + len]).unwrap(),
        bin: export.glb[28 + len..].to_vec(),
        side,
        data,
        zones,
        export,
    }
}

impl Baked {
    fn floats<const N: usize>(&self, accessor: &Value) -> Vec<[f32; N]> {
        let acc = &self.json["accessors"][accessor.as_u64().unwrap() as usize];
        let start = self.json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize]["byteOffset"].as_u64().unwrap() as usize;
        let count = acc["count"].as_u64().unwrap() as usize;
        let read = |i: usize| f32::from_le_bytes(self.bin[start + 4 * i..start + 4 * i + 4].try_into().unwrap());
        (0..count).map(|v| std::array::from_fn(|c| read(v * N + c))).collect()
    }

    /// Places on the mesh `node`, in its joint's space, with their UV, as the game would look them up.
    fn places(&self, node: &str) -> Vec<([f32; 3], [f32; 2])> {
        let nodes = self.json["nodes"].as_array().unwrap();
        let mesh = nodes.iter().find(|n| n["name"] == node).unwrap()["mesh"].as_u64().unwrap() as usize;
        let prim = &self.json["meshes"][mesh]["primitives"][0];
        let (at, uv) = (self.floats::<3>(&prim["attributes"]["POSITION"]), self.floats::<2>(&prim["attributes"]["TEXCOORD_0"]));
        let acc = &self.json["accessors"][prim["indices"].as_u64().unwrap() as usize];
        let start = self.json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize]["byteOffset"].as_u64().unwrap() as usize;
        let count = acc["count"].as_u64().unwrap() as usize;
        let index: Vec<usize> =
            self.bin[start..start + 4 * count].chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize).collect();
        const STEPS: usize = 100;
        let mut out = Vec::new();
        for t in index.chunks_exact(3) {
            for i in 0..STEPS {
                for j in 0..STEPS - i {
                    let (b, c) = ((i as f32 + 0.33) / STEPS as f32, (j as f32 + 0.33) / STEPS as f32);
                    let mix = |k: [f32; 3]| k[0] * (1.0 - b - c) + k[1] * b + k[2] * c;
                    out.push((
                        std::array::from_fn(|x| mix([at[t[0]][x], at[t[1]][x], at[t[2]][x]])),
                        std::array::from_fn(|x| mix([uv[t[0]][x], uv[t[1]][x], uv[t[2]][x]])),
                    ));
                }
            }
        }
        out
    }

    /// Mean of `channel` of `base_data` over the places on `node` that `pick` keeps.
    fn mean(&self, node: &str, channel: usize, pick: impl Fn([f32; 3]) -> bool) -> f64 {
        let values: Vec<f64> = self
            .places(node)
            .into_iter()
            .filter(|(at, _)| pick(*at))
            .map(|(_, uv)| f64::from(texel(&self.data, self.side, uv)[channel]))
            .collect();
        assert!(values.len() > 20, "too few places: {}", values.len());
        values.iter().sum::<f64>() / values.len() as f64
    }

    /// The colour-table rows found on `node`.
    fn rows(&self, node: &str) -> Vec<usize> {
        let mut rows: Vec<usize> = self
            .places(node)
            .into_iter()
            .flat_map(|(_, uv)| {
                let [a, b] = [0, 1].map(|i| texel(&self.zones[i], self.side / 2, uv));
                let all: Vec<u8> = a.into_iter().chain(b).collect();
                assert_eq!(all.iter().map(|v| u32::from(*v)).sum::<u32>(), 255, "one row per texel");
                (0..8).filter(move |&r| all[r] == 255)
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    }
}

fn texel(image: &Pixels, side: usize, uv: [f32; 2]) -> [u8; 4] {
    let [x, y] = uv.map(|v| ((v * side as f32) as usize).min(side - 1));
    image[y * side + x]
}

/// Two parts, 40 mm wide cubes, 0.3 m apart.
fn two(body: &str, bolt: &str) -> String {
    format!(
        "units(\"m\")\nhull = box(0.04, 0.04, 0.04) | mat(\"{body}\")\nslide = box(0.04, 0.04, 0.05, at=(0, 0, 0.3)) | mat(\"{bolt}\")\nbind(\"hull\", \"boss\")\nbind(\"slide\", \"bolt\")\n"
    )
}

/// A plate with a post on it, one part or two. Up is Y in the model file.
const POST: &str = r#"units("m")
plate = box(0.08, 0.08, 0.01, at=(0, 0, -0.005)) | mat("poly")
post = box(0.02, 0.02, 0.04, at=(0, 0, 0.02)) | mat("poly")
bind("plate", "boss")
bind("post", "boss")
"#;

static POST_BAKED: LazyLock<Baked> = LazyLock::new(|| bake(POST));

/// On top of the plate, `lo..hi` metres from the foot of the post.
fn beside_post([x, y, z]: [f32; 3], lo: f32, hi: f32) -> bool {
    let away = x.abs().max(z.abs()) - 0.01;
    y.abs() < 1e-5 && (lo..hi).contains(&away)
}

#[test]
fn textures_are_made_only_when_asked_for() {
    assert!(try_bake(&two("metal", "gold"), false).unwrap().textures.is_none());
    assert!(try_bake(&two("no-zone", "gold"), false).is_ok(), "any material goes without textures");
}

#[test]
fn a_material_named_after_a_zone_paints_the_part_with_the_row_of_that_zone() {
    for (body, bolt, rows) in [("metal", "gold", [6, 5]), ("glow", "poly", [2, 3]), ("body", "blue", [1, 4])] {
        let baked = bake(&two(body, bolt));
        assert_eq!(baked.rows("mesh_boss"), [rows[0]], "{body}");
        assert_eq!(baked.rows("mesh_bolt"), [rows[1]], "{bolt}");
    }
}

#[test]
fn a_suffix_gives_a_material_of_its_own_in_the_same_zone() {
    let baked = bake(&two("gold", "gold_letters"));
    assert_eq!(baked.rows("mesh_bolt"), [5]);
}

#[test]
fn a_part_without_a_zone_is_refused_by_name() {
    let error = try_bake(&two("metal", "golden"), true).unwrap_err();
    assert!(error.contains("slide") && error.contains("golden") && error.contains("poly"), "{error}");
    let bare = "units(\"m\")\nhull = box(0.04, 0.04, 0.04)\nbind(\"hull\", \"boss\")\n";
    let error = try_bake(bare, true).unwrap_err();
    assert!(error.contains("hull"), "{error}");
}

#[test]
fn a_crevice_is_shaded_and_open_faces_are_not() {
    let baked = &*POST_BAKED;
    let near = baked.mean("mesh_boss", 2, |at| beside_post(at, 0.0005, 0.004));
    let open = baked.mean("mesh_boss", 2, |at| beside_post(at, 0.027, 0.03));
    assert!(near < 190.0, "beside the post {near}");
    assert!(open > 250.0, "in the open {open}");
}

#[test]
fn wear_is_high_on_edges_level_on_faces_and_low_in_crevices() {
    let baked = &*POST_BAKED;
    let edge = baked.mean("mesh_boss", 3, |at| beside_post(at, 0.0288, 0.03));
    let flat = baked.mean("mesh_boss", 3, |at| beside_post(at, 0.012, 0.022));
    let foot = baked.mean("mesh_boss", 3, |at| beside_post(at, 0.0, 0.001));
    assert!((120.0..135.0).contains(&flat), "face {flat}");
    assert!(edge > flat + 12.0, "edge {edge}, face {flat}");
    assert!(foot < flat - 8.0, "crevice {foot}, face {flat}");
}

#[test]
fn flat_metal_sits_lower_and_glow_takes_no_dirt() {
    let baked = bake(&two("metal", "glow"));
    let middle = |at: [f32; 3]| at.iter().filter(|v| v.abs() < 0.008).count() == 2;
    let metal = baked.mean("mesh_boss", 3, middle);
    assert!((104.0..120.0).contains(&metal), "metal {metal}");
    assert!(baked.places("mesh_bolt").iter().all(|(_, uv)| {
        let t = texel(&baked.data, baked.side, *uv);
        t[2] == 255 && t[3] == 40
    }));
}

#[test]
fn surfaces_get_a_fine_relief_around_the_plain_normal() {
    let baked = bake(&two("metal", "body"));
    for channel in [0, 1] {
        let mean = baked.mean("mesh_boss", channel, |_| true);
        assert!((mean - 127.5).abs() < 4.0, "channel {channel} mean {mean}");
        let rough: Vec<u8> = baked.places("mesh_boss").iter().map(|(_, uv)| texel(&baked.data, baked.side, *uv)[channel]).collect();
        assert!(rough.iter().max().unwrap() - rough.iter().min().unwrap() > 10, "channel {channel} is flat");
    }
}

#[test]
fn pieces_on_one_patch_get_the_bake_of_the_first() {
    let copies = |posts: &str| {
        format!("units(\"m\")\na = box(0.04, 0.04, 0.04) | mat(\"poly\")\nb = box(0.04, 0.04, 0.04, at=(0, 0, 0.3)) | mat(\"poly\")\n{posts}bind(\"a\", \"boss\")\nbind(\"b\", \"bolt\")\n")
    };
    let baked = bake(&copies(""));
    assert_eq!(baked.export.report.atlas.as_ref().unwrap().shared_copies, 1);
    // Covering the copy leaves the patch as it was: nothing shades the first piece.
    let covered = bake(&copies("wall = box(0.2, 0.2, 0.01, at=(0, 0, 0.326)) | mat(\"poly\")\nbind(\"wall\", \"bolt\")\n"));
    let top = |b: &Baked| b.mean("mesh_boss", 2, |at| at[1] > 0.0199);
    assert!(top(&baked) > 250.0 && top(&covered) > 250.0, "{} {}", top(&baked), top(&covered));
}

#[test]
fn the_unit_of_the_script_makes_no_difference() {
    let metres = &*POST_BAKED;
    let mm = bake(
        r#"units("mm")
plate = box(80, 80, 10, at=(0, 0, -5)) | mat("poly")
post = box(20, 20, 40, at=(0, 0, 20)) | mat("poly")
bind("plate", "boss")
bind("post", "boss")
"#,
    );
    let data = &mm.data;
    let off = data.iter().zip(&metres.data).filter(|(a, b)| (0..4).any(|c| a[c].abs_diff(b[c]) > 2)).count();
    assert!(off * 50 < data.len(), "{off} of {} texels differ", data.len());
}

#[test]
fn the_same_script_gives_the_same_textures() {
    let [a, b] = [0, 1].map(|_| try_bake(&two("body", "gold"), true).unwrap().textures.unwrap());
    assert!(a.base_data == b.base_data && a.zones == b.zones);
}

#[test]
fn the_gaps_between_islands_are_filled_with_the_nearest_surface() {
    let baked = bake(&two("glow", "glow"));
    assert!(baked.data.iter().all(|t| t[2] == 255 && t[3] == 40), "every texel is glow");
}

#[test]
fn the_report_lists_the_zones_and_the_spread_of_the_wear() {
    let report = bake(&two("metal", "gold")).export.report.textures.unwrap();
    assert_eq!(report.size, 128);
    let zones: Vec<(&str, usize)> = report.zones.iter().map(|z| (z.zone.as_str(), z.row)).collect();
    assert_eq!(zones, [("metal", 6), ("gold", 5)]);
    let whole: f64 = report.zones.iter().map(|z| z.share).sum();
    assert!((whole - 1.0).abs() < 1e-9, "{whole}");
    assert!(report.wear_percentiles.is_sorted());
    assert!(report.wear_percentiles[0] >= 70 && report.wear_percentiles[4] <= 187);
}

#[test]
fn the_colour_rows_cover_the_zones_of_the_model() {
    let rows: Value = serde_json::from_str(&bake(&two("metal", "gold")).export.textures.unwrap().lut_rows).unwrap();
    assert_eq!(rows["6"]["0"], "#26292D");
    assert_eq!(rows["5"]["6"], "#D9B25A");
    assert_eq!(rows["0"]["0"], rows["6"]["0"], "row 0 is metal too");
}

#[test]
fn a_part_that_bends_gets_its_textures_too() {
    let model = "units(\"m\")\nhose = tube([(0, 0, i / 10) for i in range(7)], r=0.03) | mat(\"poly\", color=(0, 0, 0))\nbind(\"hose\", [\"boss\", \"bolt\"])\n";
    let done = try_bake(model, true).unwrap();
    assert_eq!(done.report.meshes[0].node, "skin");
    assert_eq!(done.report.textures.unwrap().zones[0].zone, "poly");
}
