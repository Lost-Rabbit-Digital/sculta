//! Maps of a model's shape, for wear, dirt and dust and for detail from a finer model:
//! occlusion, curvature, thickness, position and normals, ray-traced on the CPU by the vendored
//! `texturecraft-bake`. Lighting is `light.rs`; `bake.rs` is the quick bake inside `compile`.

use crate::{GameError, LoadedGameInput, Result};
use image::{ExtendedColorType, ImageEncoder};
use sculta_core::shape_mesh::{shape_mesh, uv_overlap, uv_problem};
use sculta_core::PolyMesh;
use std::path::Path;
use texturecraft_bake::{bake, BakeRequest, HighPoly, Progress};
use texturecraft_core::{BakeAntialiasing, BakeResolution, BakeSettings, BakedMap, CageType};
use texturecraft_geom::{Bvh, Mesh};

/// The maps there are: option name and file name ending, what is baked, and whether 8 bits are
/// too few for it.
const MAPS: [(&str, BakedMap, bool); 7] = [
    ("ao", BakedMap::AmbientOcclusion, false),
    ("curvature", BakedMap::Curvature, false),
    ("thickness", BakedMap::Thickness, false),
    ("position", BakedMap::Position, true),
    // Not `world_normal`: a texture folder's normal map is the file that ends in `normal.png`.
    ("normal_world", BakedMap::WorldNormal, true),
    ("normal", BakedMap::Normal, false),
    ("height", BakedMap::Height, true),
];

/// Maps that show how a finer model differs, so they need one.
const FROM_HIGH: [&str; 2] = ["normal", "height"];

#[derive(Debug, Clone)]
pub struct MapOptions {
    /// Names from `ao, curvature, thickness, position, normal_world, normal, height`. Empty:
    /// the first five, and the other two when there is a high model.
    pub maps: Vec<String>,
    /// The parts of the low model to bake. Empty: all but helpers already built into another part.
    pub parts: Vec<String>,
    /// 128 to 8192, a power of two.
    pub size: u32,
    /// Samples per texel along each axis: 1, 2, 4 or 8.
    pub samples: u32,
    /// How far rays may start from the surface, in model units. `None`: fitted to the high model.
    pub cage: Option<f64>,
    /// Texels the charts are extended by.
    pub padding: u32,
}

impl Default for MapOptions {
    fn default() -> Self {
        Self { maps: Vec::new(), parts: Vec::new(), size: 1024, samples: 1, cage: None, padding: 16 }
    }
}

/// Baked images as PNG files, each with the name it is known by.
#[derive(Debug, Clone)]
pub struct BakedMaps {
    pub maps: Vec<(&'static str, Vec<u8>)>,
    pub notes: Vec<String>,
}

/// Bake maps for `low`, whose parts share one set of UVs, with detail from `high` if given.
pub fn bake_maps(low: &LoadedGameInput, high: Option<&LoadedGameInput>, opts: &MapOptions) -> Result<BakedMaps> {
    let invalid = |m: String| GameError::InvalidOption(m);
    let mut wanted = Vec::new();
    for name in &opts.maps {
        let map = MAPS.iter().find(|m| m.0 == name).ok_or_else(|| {
            invalid(format!("unknown map '{name}' (there are {})", MAPS.map(|m| m.0).join(", ")))
        })?;
        if high.is_none() && FROM_HIGH.contains(&map.0) {
            return Err(invalid(format!("the {name} map needs a finer model (--high)")));
        }
        wanted.push(*map);
    }
    if wanted.is_empty() {
        wanted.extend(MAPS.iter().filter(|m| high.is_some() || !FROM_HIGH.contains(&m.0)));
    }

    let mut settings = BakeSettings::default();
    settings.common.resolution = BakeResolution::from_pixels(opts.size)
        .ok_or_else(|| invalid(format!("size {} must be a power of two from 128 to 8192", opts.size)))?;
    settings.common.antialiasing = match opts.samples {
        1 => BakeAntialiasing::None,
        2 => BakeAntialiasing::Subsampling2x2,
        4 => BakeAntialiasing::Subsampling4x4,
        8 => BakeAntialiasing::Subsampling8x8,
        n => return Err(invalid(format!("samples {n} must be 1, 2, 4 or 8"))),
    };
    settings.common.dilation = opts.padding.min(128);
    match opts.cage {
        None => settings.cage.kind = CageType::Automatic,
        Some(d) if d.is_finite() && d > 0.0 => {
            settings.cage.kind = CageType::DistanceBased;
            settings.cage.relative_to_bounding_box = false;
            (settings.cage.max_frontal, settings.cage.max_rear) = (d as f32, d as f32);
        }
        Some(d) => return Err(invalid(format!("cage {d} must be above 0"))),
    }
    settings.maps.select(wanted.iter().map(|m| m.1));

    let low = mesh_of(low, true, &opts.parts)?;
    let mut notes = Vec::new();
    let shared = uv_overlap(&low);
    if shared > 0.01 {
        notes.push(format!(
            "{:.0}% of the used texture area belongs to more than one face, so those faces show each other's shading. Give parts their own space: `unwrap()` one merged part, or bake them one at a time",
            shared * 100.0
        ));
    }
    let high = high.map(|h| mesh_of(h, false, &[])).transpose()?;
    let bvh = Bvh::new(&low);
    let high_bvh = high.as_ref().map(Bvh::new);
    let request = BakeRequest {
        mesh: &low,
        bvh: &bvh,
        material: 0,
        low_base_color: &[None],
        settings: &settings,
        high: high.as_ref().zip(high_bvh.as_ref()).map(|(mesh, bvh)| HighPoly { file_ids: &[], mesh, bvh, base_color: &[None] }),
        cage: None,
        skew: None,
        cage_paint: None,
        tiles: (1, 1),
    };
    let baked = bake(&request, &Progress::new()).map_err(|e| GameError::InvalidGeometry(format!("bake: {e}")))?;

    let mut maps = Vec::new();
    for (name, map, deep) in wanted {
        let texels = baked.maps.get(&map).ok_or_else(|| GameError::InvalidGeometry(format!("the {name} map was not baked")))?;
        maps.push((name, png(texels, (baked.resolution, baked.height), map.components() == 3, deep)?));
    }
    Ok(BakedMaps { maps, notes })
}

fn png(texels: &[f32], (w, h): (u32, u32), rgb: bool, deep: bool) -> Result<Vec<u8>> {
    let level = |v: &f32, top: f32| (v.clamp(0.0, 1.0) * top).round();
    let (bytes, kind): (Vec<u8>, _) = match (rgb, deep) {
        (true, false) => (texels.iter().map(|v| level(v, 255.0) as u8).collect(), ExtendedColorType::Rgb8),
        (false, false) => (texels.iter().map(|v| level(v, 255.0) as u8).collect(), ExtendedColorType::L8),
        (rgb, true) => (
            texels.iter().flat_map(|v| (level(v, 65535.0) as u16).to_ne_bytes()).collect(),
            if rgb { ExtendedColorType::Rgb16 } else { ExtendedColorType::L16 },
        ),
    };
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&bytes, w, h, kind)
        .map_err(|e| GameError::InvalidGeometry(format!("png: {e}")))?;
    Ok(out)
}

/// The parts to bake as one mesh, in the scene's own unit.
fn mesh_of(input: &LoadedGameInput, needs_uvs: bool, only: &[String]) -> Result<Mesh> {
    let parts: Vec<(String, PolyMesh)> = match input {
        LoadedGameInput::Mesh(_) if !only.is_empty() => {
            return Err(GameError::InvalidOption("parts can only be chosen in a script".into()));
        }
        LoadedGameInput::Mesh(mesh) => vec![("the model".into(), (**mesh).clone())],
        LoadedGameInput::Scene(scene) => {
            if let Some(missing) = only.iter().find(|p| !scene.placed_nodes().any(|n| n.name == p.as_str())) {
                return Err(GameError::InvalidOption(format!("there is no part '{missing}'")));
            }
            let helpers = scene.consumed_helper_names();
            let wanted = |name: &str| match only {
                [] => !crate::light::is_collider(name) && !helpers.contains(&name),
                _ => only.iter().any(|p| p == name),
            };
            scene
                .placed_nodes()
                .filter(|n| wanted(n.name))
                .map(|n| (format!("'{}'", n.name), n.world_mesh().into_owned()))
                .collect()
        }
    };
    // Repeating UVs are fine on the high model, which is only looked at.
    for (name, part) in parts.iter().filter(|_| needs_uvs) {
        if let Some(problem) = uv_problem(part, |_, _| true) {
            return Err(GameError::InvalidGeometry(format!("{name} {problem}")));
        }
    }
    let parts: Vec<&PolyMesh> = parts.iter().map(|p| &p.1).collect();
    shape_mesh(&parts, |_, _| true).map_err(GameError::InvalidGeometry)
}

/// Write each map to `<dir>/<name>_<map>.png`.
pub fn write_maps(baked: &BakedMaps, dir: &Path, name: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    for (map, png) in &baked.maps {
        std::fs::write(dir.join(format!("{name}_{map}.png")), png)?;
    }
    Ok(())
}
