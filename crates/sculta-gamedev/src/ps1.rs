//! `--ps1`: what a model needs so that a game can draw it as the first PlayStation did. Its textures
//! become small, 15-bit and unfiltered, and the maps the console had no use for are left out. How the
//! picture is drawn (jumping vertices, warping, dither) is the game's own shader's business.

use crate::textures::TextureSet;
use crate::{GameError, Result};
use sculta_core::mesh::Texture;
use sculta_core::PolyMesh;
use std::sync::Arc;

/// The widest texture the console could address.
pub const MAX_TEXTURE: u32 = 256;
/// Triangles `check --ps1` allows a model unless told otherwise.
pub const TRI_BUDGET: usize = 1000;
/// Hard pixels up close and far away, repeating.
pub(crate) const SAMPLER: [u16; 4] = [9728, 9984, 10497, 10497];

/// Shrink an image to [`MAX_TEXTURE`] and cut its colours to 5 bits a channel.
fn coarse(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    let fail = |e: image::ImageError| GameError::InvalidOption(format!("--ps1: image '{name}': {e}"));
    let mut image = image::load_from_memory(data).map_err(fail)?;
    if image.width().max(image.height()) > MAX_TEXTURE {
        image = image.resize(MAX_TEXTURE, MAX_TEXTURE, image::imageops::FilterType::Triangle);
    }
    let has_alpha = image.color().has_alpha();
    let mut pixels = image.into_rgba8();
    for p in pixels.pixels_mut() {
        for c in &mut p.0[..3] {
            let level = (u32::from(*c) * 31 + 127) / 255;
            *c = ((level * 255 + 15) / 31) as u8;
        }
    }
    let mut image = image::DynamicImage::ImageRgba8(pixels);
    if !has_alpha {
        image = image::DynamicImage::ImageRgb8(image.into_rgb8());
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).map_err(fail)?;
    Ok(png.into_inner())
}

pub(crate) fn coarsen_materials(mesh: &mut PolyMesh) -> Result<()> {
    // Materials that share an image go on sharing it.
    let mut done: Vec<(Texture, Texture)> = Vec::new();
    for m in &mut mesh.materials {
        if m.metallic_roughness_tex.take().is_some() {
            // The factors only scaled that map: alone they would make most surfaces bare metal.
            (m.metallic, m.roughness) = (0.0, 1.0);
        }
        (m.normal_tex, m.occlusion_tex) = (None, None);
        for slot in [&mut m.base_color_tex, &mut m.emissive_tex].into_iter().flatten() {
            if let Some((_, small)) = done.iter().find(|(from, _)| from == slot) {
                *slot = small.clone();
                continue;
            }
            let mut sampler = SAMPLER;
            for k in [2, 3] {
                if slot.sampler[k] != 0 {
                    sampler[k] = slot.sampler[k];
                }
            }
            let data: Arc<[u8]> = coarse(&slot.name, &slot.data)?.into();
            // Another name, as `--external-textures` saves images under theirs.
            let small = Texture { name: format!("{}_ps1", slot.name), mime: "image/png", data, sampler, alpha: slot.alpha };
            done.push((slot.clone(), small.clone()));
            *slot = small;
        }
    }
    Ok(())
}

pub(crate) fn coarsen_set(set: &TextureSet) -> Result<TextureSet> {
    let base_color = set.base_color.as_deref().map(|png| coarse(&set.material, png)).transpose()?;
    Ok(TextureSet { material: set.material.clone(), base_color, normal: None, orm: None })
}

/// The names and sizes of the images too big for the console.
pub(crate) fn oversized(mesh: &PolyMesh) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in mesh.materials.iter().flat_map(|m| m.images()).flatten() {
        let size = image::ImageReader::new(std::io::Cursor::new(&t.data[..])).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok());
        if let Some((w, h)) = size.filter(|(w, h)| w.max(h) > &MAX_TEXTURE) {
            let line = format!("{} ({w}x{h})", t.name);
            if !out.contains(&line) {
                out.push(line);
            }
        }
    }
    out
}
