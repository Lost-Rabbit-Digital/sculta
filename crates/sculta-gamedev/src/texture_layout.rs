//! `--texture-layout unity`: repack a `.glb`'s glTF metallic-roughness maps into the channels
//! Unity's Standard shader reads from one image: `R` metalness, `G` occlusion, `B` 0, `A` smoothness.
use image::ImageFormat;
use serde_json::Value;
use std::io::Cursor;

/// One output image: a glTF image, with the factors and occlusion use of the material that names it.
#[derive(PartialEq)]
struct Repack {
    source: usize,
    metallic: f64,
    roughness: f64,
    /// Whether the material's `occlusionTexture` is this same image, so its R is occlusion.
    occlusion: bool,
    name: String,
}

fn to_byte(x: f64) -> u8 {
    x.round().clamp(0.0, 255.0) as u8
}

/// The `.glb` without the repack: one PNG per distinct use of a glTF metallic-roughness image.
/// The material's `metallicFactor` and `roughnessFactor` are applied, as glTF does, and G is 255
/// where no `occlusionTexture` uses the image. The PNG is named after the glTF image name with
/// the `_orm` ending replaced by `_metallic_smoothness`. Returns no files when the model has no
/// such map. The `.glb` is not changed.
pub fn unity_metallic_smoothness(glb: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let bad = || "not a GLB file".to_string();
    if glb.get(0..4) != Some(b"glTF") {
        return Err(bad());
    }
    let word = |at: usize| glb.get(at..at + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as usize);
    let json_len = word(12).ok_or_else(bad)?;
    let json = glb.get(20..20 + json_len).ok_or_else(bad)?;
    let doc: Value = serde_json::from_slice(json).map_err(|e| format!("glTF JSON: {e}"))?;
    let bin_at = 20 + json_len;
    let bin = match word(bin_at) {
        Some(len) => glb.get(bin_at + 8..bin_at + 8 + len).ok_or_else(bad)?,
        None => &[],
    };

    let textures = doc["textures"].as_array().cloned().unwrap_or_default();
    let source_of = |index: &Value| index.as_u64().and_then(|i| textures.get(i as usize)).and_then(|t| t["source"].as_u64()).map(|s| s as usize);
    let images = doc["images"].as_array().cloned().unwrap_or_default();
    let views = doc["bufferViews"].as_array().cloned().unwrap_or_default();

    let mut uses: Vec<Repack> = Vec::new();
    for material in doc["materials"].as_array().into_iter().flatten() {
        let pbr = &material["pbrMetallicRoughness"];
        let Some(source) = source_of(&pbr["metallicRoughnessTexture"]["index"]) else { continue };
        let factor = |key: &str| pbr[key].as_f64().unwrap_or(1.0).clamp(0.0, 1.0);
        let (metallic, roughness) = (factor("metallicFactor"), factor("roughnessFactor"));
        let occlusion = source_of(&material["occlusionTexture"]["index"]) == Some(source);
        if uses.iter().any(|u| u.source == source && u.metallic == metallic && u.roughness == roughness && u.occlusion == occlusion) {
            continue;
        }
        let image = images.get(source).ok_or_else(|| format!("image {source} is missing"))?;
        let label = image["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("texture");
        let label: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '_' }).collect();
        let base = label.strip_suffix("_orm").unwrap_or(&label);
        let mut name = format!("{base}_metallic_smoothness.png");
        let mut n = 2;
        while uses.iter().any(|u| u.name == name) {
            name = format!("{base}_metallic_smoothness_{n}.png");
            n += 1;
        }
        uses.push(Repack { source, metallic, roughness, occlusion, name });
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut decoded: Vec<(usize, image::RgbaImage)> = Vec::new();
    for repack in &uses {
        if !decoded.iter().any(|(s, _)| *s == repack.source) {
            let image = images.get(repack.source).ok_or_else(|| format!("image {} is missing", repack.source))?;
            let view = image["bufferView"].as_u64().and_then(|v| views.get(v as usize)).ok_or("an image is not embedded in the .glb")?;
            let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
            let len = view["byteLength"].as_u64().unwrap_or(0) as usize;
            let bytes = bin.get(at..at + len).ok_or("an image lies outside the .glb")?;
            let orm = image::load_from_memory(bytes).map_err(|e| format!("metallic-roughness image: {e}"))?.to_rgba8();
            decoded.push((repack.source, orm));
        }
        let orm = &decoded.iter().find(|(s, _)| *s == repack.source).map(|(_, i)| i).ok_or("image not decoded")?;
        let mut out = (*orm).clone();
        for (dst, src) in out.pixels_mut().zip(orm.pixels()) {
            let [ao, rough, metal, _] = src.0;
            let occlusion = if repack.occlusion { f64::from(ao) } else { 255.0 };
            *dst = image::Rgba([
                to_byte(f64::from(metal) * repack.metallic),
                to_byte(occlusion),
                0,
                to_byte(255.0 - f64::from(rough) * repack.roughness),
            ]);
        }
        let mut png = Vec::new();
        out.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).map_err(|e| e.to_string())?;
        files.push((repack.name.clone(), png));
    }
    Ok(files)
}
