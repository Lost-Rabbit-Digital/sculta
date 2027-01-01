//! What each frame depends on, boiled down to one number, so `sculta shot --changed`
//! can skip frames whose inputs have not moved since they were last rendered.

use crate::math::V3;
use crate::{light, Renderer};
use std::path::{Path, PathBuf};

/// 64-bit FNV-1a: stable across builds and platforms, unlike `std`'s hasher.
#[derive(Clone, Copy)]
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
}

impl Fnv {
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        for &x in b {
            self.0 = (self.0 ^ x as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        self
    }

    pub fn floats(&mut self, v: &[f32]) -> &mut Self {
        for x in v {
            self.bytes(&x.to_le_bytes());
        }
        self
    }

    pub fn text(&mut self, s: &str) -> &mut Self {
        self.bytes(s.as_bytes()).bytes(&[0])
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// A file's contents, hashed; 0 if it cannot be read.
pub fn file_hash(path: &Path) -> u64 {
    std::fs::read(path).map_or(0, |b| Fnv::default().bytes(&b).finish())
}

/// The shot settings that apply to every frame alike.
fn global(r: &Renderer) -> u64 {
    let s = r.shot;
    let text = format!(
        "{} {}x{} {} {} {} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        env!("CARGO_PKG_VERSION"),
        s.width,
        s.height,
        s.samples,
        s.shutter,
        s.shading,
        s.background,
        s.world,
        s.shadows.size,
        s.shadows.distance,
        s.post,
        s.ao,
        s.fog
    );
    let mut h = Fnv::default();
    h.text(&text).u64(r.scene.sky_hash).u64(r.scene.sheet_hash);
    // A clip poses its parts from the file and the frame: hash both, and the clip.
    for m in &s.models {
        for c in m.plays() {
            h.text(&format!("{} {c:?}", m.glb));
        }
    }
    for p in &r.scene.posed {
        h.u64(p.rig.hash);
        for t in p.face.iter().flat_map(|s| &s.talks).chain(p.voices.iter().map(|v| &v.talk)) {
            h.u64(t.hash);
        }
    }
    if !s.speech.is_empty() {
        h.text(&format!("{:?}", s.speech));
    }
    if s.motion_blur != "samples" {
        h.text(&s.motion_blur);
    }
    if s.texture_filter != "linear" {
        h.text(&s.texture_filter);
    }
    if !s.particles.is_empty() {
        h.text(&format!("{:?}", s.particles));
    }
    if !s.decals.is_empty() {
        h.text(&format!("{:?}", s.decals));
    }
    if let Some(retro) = &s.retro {
        h.text(&format!("{retro:?}"));
    }
    if let Some(real) = &s.real {
        // Lamp sizes, too, which only this style reads.
        h.text(&format!("{real:?} {:?}", s.lights));
    }
    h.finish()
}

impl Renderer<'_> {
    /// One number for everything frame `f` shows: the camera over the shutter, the
    /// lights, the look, and every part that is in view or could cast a shadow into
    /// it, with its mesh, materials and textures. Equal numbers mean equal frames.
    pub fn frame_key(&self, f: i32) -> u64 {
        let shot = self.shot;
        let mut h = Fnv::default();
        h.u64(global(self)).bytes(&f.to_le_bytes());
        let crate::shot::Moment { cut, at: now, speed } = shot.moment(f);
        if !shot.edit.is_empty() {
            h.floats(&[now, speed]);
        }
        let look = self.look_at(now);
        let n = shot.samples.max(1);
        let mut subs = vec![self.sub_frame(cut, now, now, [0.0; 2], &look)];
        for k in 0..n {
            let time = if n == 1 { now } else { now + shot.shutter * speed * ((k as f32 + 0.5) / n as f32 - 0.5) };
            subs.push(self.sub_frame(cut, now, time, [0.0; 2], &look));
        }
        for s in &subs {
            let v = &s.view;
            h.floats(&[v.eye, v.right, v.up, v.fwd].concat()).floats(&[v.focal, v.near, v.far]);
        }
        let lights = light::light_state(shot, now);
        for l in &lights {
            h.floats(&l.vec).floats(&l.rgb).bytes(&[l.point as u8, l.shadow as u8]).floats(&[l.range]);
            if let Some(c) = &l.cone {
                h.floats(&c.axis).floats(&[c.cos_edge, c.soft]);
            }
        }
        h.floats(&look.tint).floats(&look.ambient).floats(&[look.exposure]);
        if let Some(g) = &look.fog {
            h.floats(&g.color).floats(&[g.density, g.glow]);
        }
        let cam = shot.camera_at(cut);
        h.floats(&[cam.focus.as_ref().map_or(0.0, |s| s.at(now)), cam.aperture.as_ref().map_or(0.0, |s| s.at(now))]);
        // Parts near enough the camera to cast into the shadow maps, as well as those in view.
        let mid = &subs[0].view;
        let reach = 0.5 * shot.shadows.distance;
        let corner = 0.5 * (shot.width as f32).hypot(shot.height as f32) / mid.focal;
        let shadow_radius = (reach * reach + (corner * shot.shadows.distance).powi(2)).sqrt();
        let centre = crate::math::add(mid.eye, crate::math::scale(mid.fwd, reach));
        let suns = lights.iter().any(|l| l.shadow && !l.point);
        // A lamp's shadows can fall from anything that is not see-through.
        let lamps = lights.iter().any(|l| l.shadow && l.point);
        for (pi, part) in self.scene.parts.iter().enumerate() {
            let seen = subs.iter().any(|s| s.seen[pi]) || self.scene.posed.iter().any(|p| p.part == pi);
            let casts = suns && look.alpha[pi] >= 0.5 && {
                let x = &subs[0].xf[pi];
                // A sun's map covers a column through this sphere, so only the sideways distance counts.
                let c = crate::math::sub(x.point(part.center), centre);
                lights.iter().filter(|l| l.shadow && !l.point).any(|l| {
                    let along = crate::math::dot(c, l.vec);
                    (crate::math::dot(c, c) - along * along).max(0.0).sqrt() < shadow_radius + part.radius * x.scale
                })
            };
            // Path traced, everything lights everything else.
            if !seen && !casts && !(lamps && look.alpha[pi] >= 0.5) && shot.real.is_none() {
                continue;
            }
            h.u64(pi as u64).u64(self.part_hash[pi]).floats(&[look.alpha[pi]]);
            for s in &subs {
                let x = &s.xf[pi];
                h.floats(&[x.rot[0], x.rot[1], x.rot[2], x.t].concat()).floats(&[x.scale]);
            }
            let mut mats: Vec<u32> = part.tri_mat.clone();
            mats.sort_unstable();
            mats.dedup();
            for m in mats {
                h.u64(self.mat_hash[m as usize]).floats(&look.base[m as usize]).floats(&[look.glow[m as usize]]);
            }
        }
        if !shot.lines.is_empty() || !shot.labels.is_empty() {
            self.overlay_key(&mut h, &subs[0], &look);
        }
        h.finish()
    }
}

/// Hash of a part's mesh, placed once at load.
pub(crate) fn part_hash(p: &crate::Part) -> u64 {
    let mut h = Fnv::default();
    h.text(&p.name).text(p.group.as_deref().unwrap_or(""));
    let flat = |v: &[V3]| v.iter().flat_map(|c| c.iter().copied()).collect::<Vec<f32>>();
    h.floats(&flat(&p.pos)).floats(&flat(&p.nrm)).floats(&flat(&p.col)).floats(&p.uv.iter().flat_map(|u| u.iter().copied()).collect::<Vec<f32>>());
    for m in &p.tri_mat {
        h.bytes(&m.to_le_bytes());
    }
    h.finish()
}

/// Hash of a material's settings and its texture files.
pub(crate) fn mat_hash(m: &crate::Mat) -> u64 {
    let mut h = Fnv::default();
    h.text(&format!("{} {:?} {} {} {} {:?} {} {:?} {:?}", m.name, m.base, m.alpha, m.metallic, m.roughness, m.emissive, m.double_sided, m.procedural, m.fade));
    if let Some(w) = &m.wear {
        h.text(&format!("{w:?}"));
    }
    if let Some(c) = &m.contours {
        h.text(&format!("{c:?}"));
    }
    if let Some(z) = &m.fuzz {
        h.text(&format!("{z:?}"));
    }
    if m.alpha_mode != crate::AlphaMode::Opaque {
        h.text(&format!("{:?}", m.alpha_mode));
    }
    if let Some(r) = &m.relief {
        h.u64(r.hash);
    }
    for (t, maps) in &m.tiles {
        h.text(&format!("{t:?}")).u64(maps.hash);
    }
    if m.transmission > 0.0 || m.ior != 1.5 {
        h.floats(&[m.transmission, m.ior]);
    }
    h.u64(m.maps.as_ref().map_or(0, |t| t.hash)).u64(m.emissive_map.as_ref().map_or(0, |e| e.1));
    h.finish()
}

/// Where `sculta shot --changed` keeps the keys of the frames written to `pattern`:
/// `frames/f_%04d.png` keeps them in `frames/f_keys.txt`.
pub fn keys_path(pattern: &str) -> PathBuf {
    let p = Path::new(pattern);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.split(['%', '#']).next().unwrap_or("").to_string();
    let file = if stem.len() < name.len() { format!("{stem}keys.txt") } else { format!("{name}.keys.txt") };
    p.with_file_name(file)
}

/// The keys file as frame -> key; the last line for a frame wins.
pub fn read_keys(path: &Path) -> std::collections::HashMap<i32, u64> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (f, k) = l.split_once(' ')?;
            Some((f.trim().parse().ok()?, u64::from_str_radix(k.trim(), 16).ok()?))
        })
        .collect()
}
