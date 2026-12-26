//! The images behind `mat(..., texture=)`: a folder of PBR maps, one image, or a texture recipe.

use crate::mesh::{Material, Texture, TextureAlpha};
use crate::scene::Scene;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The PNG or JPEG files of one material.
#[derive(Debug, Clone, Default)]
pub struct MapFiles {
    pub base_color: Option<Arc<[u8]>>,
    /// Tangent space, +Y up.
    pub normal: Option<Arc<[u8]>>,
    /// R = occlusion, G = roughness, B = metallic.
    pub orm: Option<Arc<[u8]>>,
    /// Metres one repeat covers, where a recipe states it.
    pub meters: Option<f64>,
    /// Whether the folder also holds the maps of other materials.
    pub shared: bool,
}

/// How exporters write a name into a file name: `Metal 01` as `Metal_01`. Lower case here.
fn plain_name(name: &str) -> String {
    let name = name.to_lowercase();
    name.trim_end_matches(|c: char| !c.is_alphanumeric()).replace(|c: char| !c.is_alphanumeric(), "_")
}

/// What `mat()` says about its texture.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextureUse<'a> {
    /// A built-in surface (`wood`), a folder, an image (on disk or attached as an asset) or a
    /// `.tcgraph` recipe.
    pub source: &'a str,
    /// Model units one repeat covers. `None`: what the recipe states, or one metre.
    pub tile: Option<f64>,
    /// Width a recipe is cooked at, and the shift of its random seeds.
    pub size: Option<usize>,
    pub seed: u32,
    /// The colour of a recipe that has one to choose, in display values.
    pub color: Option<[f32; 3]>,
    /// A recipe's colours only, few and coarse, for the look of old consoles.
    pub retro: bool,
}

/// What came of [`Scene::texture_material`].
#[derive(Debug, Clone, Default)]
pub struct Textured {
    /// What the script's author should know.
    pub notes: Vec<String>,
    /// Whether the images already have [`TextureUse::color`].
    pub colored: bool,
}

impl MapFiles {
    /// Reads `*basecolor.png` (or `*albedo.png`), `*normal.png` and `*orm.png` (or
    /// `*occlusionroughnessmetallic.png`, the name glTF export presets use) from `dir`.
    ///
    /// Where `dir` holds the maps of several materials, as TextureCraft exports them, those named
    /// `<material>_...` or `mesh_<material>_...` are taken.
    pub fn from_dir(dir: &Path, material: &str) -> Result<Self, String> {
        Self::from_dir_with(dir, material, |p| Ok(p.to_path_buf()))
    }

    fn from_dir_with(dir: &Path, material: &str, allowed: impl Fn(&Path) -> Result<PathBuf, String>) -> Result<Self, String> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("texture folder '{}': {e}", dir.display()))?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        files.sort();
        // Each kind of map, with whose it is: the file name before the ending.
        let kinds = [&["basecolor.png", "albedo.png"][..], &["normal.png"], &["orm.png", "occlusionroughnessmetallic.png"]];
        let mut hits = kinds.map(|endings| {
            let owner = |p: &PathBuf| {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                endings.iter().find_map(|e| name.strip_suffix(e)).map(plain_name)
            };
            files.iter().filter_map(|p| Some((owner(p)?, p))).collect::<Vec<_>>()
        });
        // One kind with several files makes the whole folder a shared one. Otherwise a material
        // without a normal map would get that of its neighbour.
        let shared = hits.iter().any(|h| h.len() > 1);
        if shared {
            let mut owners: Vec<String> = hits.iter().flatten().map(|(owner, _)| owner.clone()).collect();
            owners.sort();
            owners.dedup();
            let name = plain_name(material);
            for (found, endings) in hits.iter_mut().zip(kinds) {
                found.retain(|(owner, _)| *owner == name || owner.strip_prefix("mesh_") == Some(name.as_str()));
                if found.len() > 1 {
                    return Err(format!("texture folder '{}' has more than one {} file for '{material}'", dir.display(), endings[0]));
                }
            }
            if hits.iter().all(Vec::is_empty) {
                return Err(format!(
                    "texture folder '{}' has the maps of several materials ({}), but none named '{material}'",
                    dir.display(),
                    owners.iter().map(|o| if o.is_empty() { "one without a name" } else { o }).collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let find = |kind: usize| -> Result<Option<Arc<[u8]>>, String> {
            let Some((_, path)) = hits[kind].first() else {
                return Ok(None);
            };
            let bytes = std::fs::read(allowed(path)?).map_err(|e| format!("{}: {e}", path.display()))?;
            if !bytes.starts_with(PNG) {
                return Err(format!("{} is not a PNG", path.display()));
            }
            Ok(Some(bytes.into()))
        };
        let set = Self {
            base_color: find(0)?,
            normal: find(1)?,
            orm: find(2)?,
            meters: None,
            shared,
        };
        if set.base_color.is_none() && set.normal.is_none() && set.orm.is_none() {
            return Err(format!("texture folder '{}' has no *basecolor.png, *normal.png or *orm.png", dir.display()));
        }
        Ok(set)
    }

    fn image(bytes: Vec<u8>) -> Result<Self, String> {
        if !bytes.starts_with(PNG) && !bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            return Err("not a PNG or JPEG image".to_string());
        }
        Ok(Self { base_color: Some(bytes.into()), ..Self::default() })
    }

    /// Height over width of the images; square when they do not say (JPEG).
    fn aspect(&self) -> f64 {
        let first = [&self.base_color, &self.normal, &self.orm].into_iter().flatten().next();
        let word = |b: &[u8], at: usize| b.get(at..at + 4).map(|w| f64::from(u32::from_be_bytes([w[0], w[1], w[2], w[3]])));
        match first.filter(|b| b.starts_with(PNG)).map(|b| (word(b, 16), word(b, 20))) {
            Some((Some(w), Some(h))) if w > 0.0 && h > 0.0 => h / w,
            _ => 1.0,
        }
    }
}

/// The surfaces `mat(texture=)` knows by name.
pub const SURFACE_NAMES: [&str; 10] =
    ["wood", "stone", "brick", "metal", "paint", "rust", "leather", "cloth", "concrete", "ground"];

/// Whether `mat(texture=)` cooks `source` rather than reading images.
pub fn is_recipe(source: &str) -> bool {
    SURFACE_NAMES.contains(&source) || Path::new(source).extension().is_some_and(|e| e.eq_ignore_ascii_case("tcgraph"))
}

impl Scene {
    /// Give `mat` the images `what` names.
    /// The files are found, and limited, the way `load()` finds and limits its own.
    pub fn texture_material(&self, mat: &mut Material, what: &TextureUse) -> Result<Textured, String> {
        let (mut notes, mut colored) = (Vec::new(), false);
        let files = if is_recipe(what.source) {
            self.cook_recipe(what, &mut notes, &mut colored)?
        } else {
            if what.size.is_some() || what.seed != 0 || what.retro {
                notes.push("texture_size=, seed= and style= only apply to built-in surfaces and .tcgraph recipes".to_string());
            }
            match self.assets.get(what.source) {
                Some(bytes) => MapFiles::image(bytes.clone()),
                None => {
                    let path = self.resolve_import_path(what.source)?;
                    if path.is_dir() {
                        MapFiles::from_dir_with(&path, &mat.name, |p| self.resolve_import_path(&p.to_string_lossy()))
                    } else {
                        std::fs::read(&path).map_err(|e| e.to_string()).and_then(MapFiles::image)
                    }
                }
            }
            .map_err(|e| format!("texture '{}': {e}", what.source))?
        };
        let across = what.tile.unwrap_or(files.meters.unwrap_or(1.0) / self.unit.meters_per_unit());
        if !across.is_finite() || across <= 0.0 {
            return Err(format!("tile={across} must be above 0"));
        }
        mat.tile = Some([across, across * files.aspect()]);

        // Unlike recipes of one file get unlike names, which external textures are saved under.
        let mut stem = Path::new(what.source).file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if is_recipe(what.source) {
            if let Some(size) = what.size {
                stem += &format!("_{size}px");
            }
            if what.seed != 0 {
                stem += &format!("_seed{}", what.seed);
            }
            if let Some(rgb) = what.color.filter(|_| colored) {
                stem.push('_');
                rgb.iter().for_each(|c| stem += &format!("{:02x}", (c.clamp(0.0, 1.0) * 255.0).round() as u8));
            }
            if what.retro {
                stem += "_retro";
            }
        }
        if files.shared {
            stem += &format!("_{}", plain_name(&mat.name));
        }
        let texture = |map: &str, data: Arc<[u8]>| Texture {
            name: format!("{stem}_{map}"),
            mime: if data.starts_with(PNG) { "image/png" } else { "image/jpeg" },
            data,
            // Retro textures keep their pixels up close.
            sampler: if what.retro && is_recipe(what.source) { [9728, 9984, 10497, 10497] } else { [0; 4] },
            alpha: TextureAlpha::Opaque,
        };
        mat.base_color_tex = files.base_color.map(|data| {
            // PNG colour types 4 and 6 have an alpha channel.
            let cut = data.starts_with(PNG) && matches!(data.get(25), Some(4 | 6));
            if cut && !is_recipe(what.source) {
                notes.push(format!(
                    "texture '{}' has an alpha channel, so it is cut out where alpha is under 0.5; save it without one if it is opaque",
                    what.source
                ));
            }
            let alpha = if cut { TextureAlpha::Mask(0.5f32.to_bits()) } else { TextureAlpha::Opaque };
            Texture { alpha, ..texture("basecolor", data) }
        });
        mat.normal_tex = files.normal.map(|data| texture("normal", data));
        mat.metallic_roughness_tex = files.orm.map(|data| texture("orm", data));
        mat.occlusion_tex = mat.metallic_roughness_tex.clone();
        Ok(Textured { notes, colored })
    }

    #[cfg(not(feature = "recipes"))]
    fn cook_recipe(&self, what: &TextureUse, _: &mut Vec<String>, _: &mut bool) -> Result<MapFiles, String> {
        Err(format!(
            "texture '{}': this build cannot cook recipes; use the native sculta, or a folder of images",
            what.source
        ))
    }

    #[cfg(feature = "recipes")]
    fn cook_recipe(&self, what: &TextureUse, notes: &mut Vec<String>, colored: &mut bool) -> Result<MapFiles, String> {
        use sculta_texture::{Access, Recipe, Surface};
        let fail = |e: String| format!("texture '{}': {e}", what.source);
        if what.size.is_some_and(|s| !(1..=4096).contains(&s)) {
            return Err(fail("texture_size must be 1 to 4096".to_string()));
        }
        // Other recipes come from disk only, so a sandboxed server never spends time on a stranger's.
        let (text, path) = match Surface::find(what.source) {
            Some(surface) => (surface.recipe.to_string(), PathBuf::new()),
            None => {
                let path = self.resolve_import_path(what.source)?;
                (std::fs::read_to_string(&path).map_err(|e| fail(e.to_string()))?, path)
            }
        };
        let dir = path.parent().unwrap_or(Path::new(""));
        let roots: Vec<PathBuf> = self.fs_import_root.iter().chain(self.fs_import_roots()).cloned().collect();
        let access = if roots.is_empty() { Access::Anywhere } else { Access::Within(roots) };
        let mut recipe = Recipe::parse_with(&text, dir, access).map_err(fail)?;
        recipe.reseed(what.seed);
        *colored = what.color.is_some_and(|rgb| recipe.set_color(rgb));
        notes.extend(recipe.unknown_settings().into_iter().map(fail));

        let key = cooked::Key {
            text,
            size: what.size,
            seed: what.seed,
            color: what.color.filter(|_| *colored).map(|rgb| rgb.map(f32::to_bits)),
            retro: what.retro,
        };
        let cacheable = recipe.is_self_contained();
        if let Some(files) = cooked::find(&key).filter(|_| cacheable) {
            return Ok(files);
        }
        let maps = if what.retro { recipe.cook_retro(what.size.unwrap_or(64)) } else { recipe.cook(what.size) }.map_err(fail)?;
        let files = MapFiles {
            base_color: maps.base_color.map(Into::into),
            normal: maps.normal.map(Into::into),
            orm: maps.orm.map(Into::into),
            meters: recipe.tile(),
            shared: false,
        };
        if files.base_color.is_none() && files.normal.is_none() && files.orm.is_none() {
            return Err(fail("the recipe has no basecolor, normal, ambient_occlusion, roughness or metallic output".to_string()));
        }
        if cacheable {
            cooked::keep(key, &files);
        }
        Ok(files)
    }
}

/// Recipes cooked by this process, so that parts sharing one, and scripts run again, wait once.
#[cfg(feature = "recipes")]
mod cooked {
    use super::MapFiles;
    use std::sync::{Mutex, PoisonError};

    #[derive(PartialEq, Eq)]
    pub(super) struct Key {
        pub text: String,
        pub size: Option<usize>,
        pub seed: u32,
        pub color: Option<[u32; 3]>,
        pub retro: bool,
    }

    const KEPT: usize = 16;
    static COOKED: Mutex<Vec<(Key, MapFiles)>> = Mutex::new(Vec::new());

    pub(super) fn find(key: &Key) -> Option<MapFiles> {
        let list = COOKED.lock().unwrap_or_else(PoisonError::into_inner);
        list.iter().find(|(k, _)| k == key).map(|(_, files)| files.clone())
    }

    pub(super) fn keep(key: Key, files: &MapFiles) {
        let mut list = COOKED.lock().unwrap_or_else(PoisonError::into_inner);
        if list.len() == KEPT {
            list.remove(0);
        }
        list.push((key, files.clone()));
    }
}

/// Take the images out of the `.glb` at `path` and save them beside it, so that models that share
/// a texture share its file. An image keeps its name (`brick_basecolor.png`); a second, different
/// one of that name in the same model gets a number. Returns the names of files whose earlier
/// contents were replaced.
pub fn externalize_images(path: &Path) -> Result<Vec<String>, String> {
    let fail = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let glb = std::fs::read(path).map_err(|e| fail(path, e))?;
    let (glb, images) = split_images(&glb)?;
    let mut replaced = Vec::new();
    for (name, bytes) in images {
        let file = path.with_file_name(&name);
        match std::fs::read(&file) {
            Ok(old) if old == bytes => continue,
            Ok(_) => replaced.push(name),
            Err(_) => {}
        }
        std::fs::write(&file, bytes).map_err(|e| fail(&file, e))?;
    }
    std::fs::write(path, glb).map_err(|e| fail(path, e))?;
    Ok(replaced)
}

type NamedFile = (String, Vec<u8>);

/// A GLB without its embedded images, which it names by file instead, and those files.
pub fn split_images(glb: &[u8]) -> Result<(Vec<u8>, Vec<NamedFile>), String> {
    use serde_json::{json, Value};
    let word = |at: usize| glb.get(at..at + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as usize);
    let chunk = |at: usize| word(at).and_then(|len| glb.get(at + 8..at + 8 + len));
    let bad = || "not a GLB file".to_string();
    if !glb.starts_with(b"glTF") {
        return Err(bad());
    }
    let text = chunk(12).ok_or_else(bad)?;
    let mut doc: Value = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    let Some(bin) = chunk(20 + text.len()) else {
        return Ok((glb.to_vec(), Vec::new()));
    };
    let views = doc["bufferViews"].as_array().cloned().unwrap_or_default();
    let slice = |view: &Value| {
        let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
        bin.get(at..at + view["byteLength"].as_u64()? as usize)
    };

    let mut files: Vec<NamedFile> = Vec::new();
    let mut gone = vec![false; views.len()];
    for image in doc["images"].as_array_mut().into_iter().flatten() {
        let Some(i) = image["bufferView"].as_u64().map(|i| i as usize) else { continue };
        let bytes = views.get(i).and_then(slice).ok_or("an image lies outside the file")?.to_vec();
        gone[i] = true;
        let ext = if image["mimeType"] == "image/jpeg" { "jpg" } else { "png" };
        let label = image["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("texture");
        // Only characters that need no escaping in a URI, and are safe in a file name.
        let label: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '_' }).collect();
        let mut name = format!("{label}.{ext}");
        let mut n = 2;
        while files.iter().any(|(f, b)| f.eq_ignore_ascii_case(&name) && *b != bytes) {
            name = format!("{label}_{n}.{ext}");
            n += 1;
        }
        let keep = image["name"].take();
        *image = json!({ "uri": name });
        if !keep.is_null() {
            image["name"] = keep;
        }
        if !files.iter().any(|(f, _)| *f == name) {
            files.push((name, bytes));
        }
    }
    if files.is_empty() {
        return Ok((glb.to_vec(), files));
    }

    let mut out = Vec::with_capacity(bin.len());
    let (mut kept, mut moved) = (Vec::new(), vec![0; views.len()]);
    for (i, view) in views.iter().enumerate().filter(|(i, _)| !gone[*i]) {
        let bytes = slice(view).ok_or("a buffer view lies outside the file")?;
        moved[i] = kept.len();
        let mut view = view.clone();
        view["byteOffset"] = json!(out.len());
        kept.push(view);
        out.extend_from_slice(bytes);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    fn renumber(v: &mut Value, moved: &[usize]) {
        match v {
            Value::Object(o) => {
                for (key, v) in o {
                    match v.as_u64().filter(|_| key == "bufferView").and_then(|i| moved.get(i as usize)) {
                        Some(&i) => *v = json!(i),
                        None => renumber(v, moved),
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| renumber(v, moved)),
            _ => {}
        }
    }
    renumber(&mut doc, &moved);
    doc["bufferViews"] = kept.into();
    doc["buffers"][0]["byteLength"] = json!(out.len());

    let mut text = doc.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut glb = Vec::with_capacity(28 + text.len() + out.len());
    glb.extend_from_slice(b"glTF");
    for n in [2, 28 + text.len() + out.len(), text.len()] {
        glb.extend_from_slice(&(n as u32).to_le_bytes());
    }
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&text);
    glb.extend_from_slice(&(out.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&out);
    Ok((glb, files))
}
