use sculta_cine::{skin, Scene};
use serde_json::json;

/// A textured quad, sampled with these `textureInfo` extensions.
fn quad_glb(extensions: serde_json::Value) -> Vec<u8> {
    let mut png = Vec::new();
    let mut enc = png::Encoder::new(&mut png, 2, 1);
    enc.set_color(png::ColorType::Rgb);
    enc.write_header().expect("png header").write_image_data(&[255, 0, 0, 0, 0, 255]).expect("png data");
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let mut bin = floats(&[-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0]);
    bin.extend(floats(&[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]));
    bin.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()));
    let image_at = bin.len();
    bin.extend(&png);
    bin.resize(bin.len().next_multiple_of(4), 0);
    let gltf = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"name": "card", "mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "extensions": extensions}}}],
        "textures": [{"source": 0}], "images": [{"bufferView": 3, "mimeType": "image/png"}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 2, "componentType": 5123, "count": 6, "type": "SCALAR"}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": 48, "byteLength": 32},
            {"buffer": 0, "byteOffset": 80, "byteLength": 12},
            {"buffer": 0, "byteOffset": image_at, "byteLength": png.len()}],
        "buffers": [{"byteLength": bin.len()}]
    });
    let mut text = gltf.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF".to_vec();
    for n in [2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4E4F_534A] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(&text);
    for n in [bin.len() as u32, 0x004E_4942] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(bin);
    glb
}

#[test]
fn animated_models_sample_textures_like_static_ones() {
    let moved = json!({"KHR_texture_transform": {"offset": [0.5, 0.25], "scale": [0.5, 2.0], "rotation": 0.3}});
    for extensions in [json!({}), moved] {
        let glb = quad_glb(extensions.clone());
        let mut fixed = Scene::new();
        for (name, mesh) in sculta_core::import::read_glb_parts(&glb, None).expect("static load") {
            fixed.add_mesh(&name, None, &mesh);
        }
        let mut posed = Scene::new();
        skin::load(&mut posed, &glb, None, None, 0.0, None, 24.0, 0.0).expect("animated load");
        let (a, b) = (&fixed.parts[0].uv, &posed.parts[0].uv);
        assert_eq!(a.len(), b.len());
        let same = a.iter().zip(b).all(|(p, q)| (p[0] - q[0]).abs() < 1e-5 && (p[1] - q[1]).abs() < 1e-5);
        assert!(same, "{extensions}: static {a:?}, animated {b:?}");
    }
}
