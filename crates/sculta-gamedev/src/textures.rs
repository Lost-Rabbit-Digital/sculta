//! External PBR texture sets: maps authored elsewhere (MaterialCraft, TextureCraft,
//! Material Maker, a photo scan) embedded into the `.glb` by material name.
//!
//! PNG bytes are copied as they are, so no image decoder is needed. `orm` must
//! already be packed the glTF way: R = occlusion, G = roughness, B = metallic.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TextureSet {
    /// Name of the `mat(...)` this set replaces.
    pub material: String,
    pub base_color: Option<Vec<u8>>,
    /// Tangent-space normal map, OpenGL convention (+Y up), as glTF requires.
    pub normal: Option<Vec<u8>>,
    pub orm: Option<Vec<u8>>,
}

impl TextureSet {
    /// Reads `*basecolor.png` (or `*albedo.png`), `*normal.png` and `*orm.png` (or
    /// `*occlusionroughnessmetallic.png`, the name glTF export presets use) from `dir`,
    /// which may hold the maps of other materials too.
    pub fn from_dir(material: &str, dir: &Path) -> Result<Self, String> {
        let files = sculta_core::map_files::MapFiles::from_dir(dir, material)?;
        let owned = |map: Option<std::sync::Arc<[u8]>>| map.map(|bytes| bytes.to_vec());
        Ok(Self {
            material: material.to_string(),
            base_color: owned(files.base_color),
            normal: owned(files.normal),
            orm: owned(files.orm),
        })
    }

    /// Parses a `material=folder` command-line value.
    pub fn parse_spec(spec: &str) -> Result<Self, String> {
        let (material, dir) = spec
            .split_once('=')
            .ok_or_else(|| format!("expected <material>=<folder>, got '{spec}'"))?;
        Self::from_dir(material, Path::new(dir))
    }
}
