//! The shot file: what to load, how it moves, and which camera sees each frame.
//!
//! Coordinates are Sculta's right-handed Z-up metres. Frame numbers are the
//! shot's own (Blender-style, usually starting at 1); keys interpolate linearly
//! unless a key says otherwise ([`Ease`]), and hold their end values outside the keyed range.

use crate::math::{Xform, V3};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub width: usize,
    pub height: usize,
    #[serde(default = "default_fps")]
    pub fps: f32,
    /// First and last frame, inclusive.
    pub frames: [i32; 2],
    /// Directory the model and texture paths are relative to (default: the shot file's directory).
    #[serde(default)]
    pub root: Option<String>,
    pub models: Vec<Model>,
    /// Several characters who fight each other; [`crate::read_shot`] works it out into `groups` and `clips`.
    #[serde(default)]
    pub fight: Option<crate::fight::Fight>,
    /// What [`crate::read_shot`] found worth saying about the shot.
    #[serde(skip)]
    pub notes: Vec<String>,
    /// Named transforms that whole models follow, keyed over frames.
    #[serde(default)]
    pub groups: BTreeMap<String, Group>,
    /// Camera cuts; each holds from its `start` frame until the next cut's.
    pub cameras: Vec<CameraCut>,
    /// Drop parts whose name starts with `prefix` and whose bounds centre lies
    /// within `radius` of any segment (keeps lines of sight clear).
    #[serde(default)]
    pub cull: Vec<Cull>,
    /// Display sRGB background colour (shorthand for `world.color`, and unused beside it).
    #[serde(default)]
    pub background: [f32; 3],
    /// What lies behind the scene and lights it softly.
    #[serde(default)]
    pub world: Option<World>,
    #[serde(default)]
    pub lights: Vec<Light>,
    #[serde(default)]
    pub shadows: Shadows,
    /// Sub-frame samples per frame: each is jittered by a sub-pixel offset (anti-aliasing)
    /// and, with `shutter`, placed at a different time (motion blur). 1 = off.
    #[serde(default = "one_sample")]
    pub samples: usize,
    /// `adaptive` reuses a surface's colour between sub-frames once it has settled;
    /// `full` shades every sub-frame of every pixel.
    #[serde(default = "adaptive")]
    pub shading: String,
    /// `linear` blends texels and mip levels; `nearest` shows each texel of the
    /// full-size texture as a hard-edged square (pixel art).
    #[serde(default = "linear")]
    pub texture_filter: String,
    /// Use the normal and metallic-roughness images inside the models in this style too.
    #[serde(default)]
    pub model_maps: bool,
    /// Shutter in frames (Blender's motion blur Shutter); 0 = no motion blur.
    #[serde(default)]
    pub shutter: f32,
    /// `samples` shows fast things once per sub-frame; `smooth` draws each fast spot
    /// along the way it travels, so there are no separate copies.
    #[serde(default = "sampled")]
    pub motion_blur: String,
    /// Stretches of the shot to show one after another, each at its own speed. With
    /// these, the frames written are numbered from 1 and `frames` is only what can be shown.
    #[serde(default)]
    pub edit: Vec<Take>,
    /// Bloom, exposure and view transform.
    #[serde(default)]
    pub post: Post,
    /// Screen-space ambient occlusion: contact shadows where surfaces meet.
    #[serde(default)]
    pub ao: Option<Ao>,
    /// Distance and height fog.
    #[serde(default)]
    pub fog: Option<Fog>,
    /// Emitters of soft puffs: smoke, exhaust, dust.
    #[serde(default)]
    pub particles: Vec<Emitter>,
    /// Soft patches projected onto the opaque surfaces (oil stains, scorch marks).
    #[serde(default)]
    pub decals: Vec<Decal>,
    /// Edges, cuts and paths of a set width in pixels, drawn over the picture.
    #[serde(default)]
    pub lines: Vec<crate::overlay::Line>,
    /// Text on points of the scene or of the picture.
    #[serde(default)]
    pub labels: Vec<crate::overlay::Label>,
    /// Material overrides by name (applied to every model).
    #[serde(default)]
    pub materials: BTreeMap<String, MatOverride>,
    /// Lines that characters say: each moves mouth and jaw parts over time.
    #[serde(default)]
    pub speech: Vec<Speech>,
    /// `ps1`, `photoreal` or `lowpoly`; load such a shot with [`crate::parse_shot`] or [`crate::read_shot`].
    #[serde(default)]
    pub style: Option<String>,
    /// Settings of the PS1 look, used when `style` or `--ps1` turns it on.
    #[serde(default)]
    pub ps1: Option<crate::ps1::Ps1>,
    /// The look as set up by [`crate::ps1::parse`].
    #[serde(skip)]
    pub retro: Option<crate::ps1::Retro>,
    /// Settings of the photoreal look, used when `style` or `--photoreal` turns it on.
    #[serde(default)]
    pub photoreal: Option<crate::photoreal::Photoreal>,
    /// Settings of the low-poly look, used when `style` or `--lowpoly` turns it on.
    #[serde(default)]
    pub lowpoly: Option<crate::lowpoly::Lowpoly>,
    /// Whether [`crate::lowpoly::parse`] has filled that look in.
    #[serde(skip)]
    pub stylized: bool,
    /// The look as set up by [`crate::parse_shot`].
    #[serde(skip)]
    pub real: Option<crate::photoreal::Photoreal>,
}

/// A stretch of the shot in the edit: frames `from` up to but not including `to`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Take {
    pub from: f32,
    pub to: f32,
    /// Frames of the shot per frame shown, keyed over the shot's frames: 0.25 is slow motion.
    #[serde(default = "one_scalar")]
    pub speed: Scalar,
}

fn one_scalar() -> Scalar {
    Scalar::Const(1.0)
}

/// What a written frame shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    /// The shot's frame that picks the camera.
    pub cut: i32,
    /// Time in the shot's frames.
    pub at: f32,
    /// How fast the shot's time passes; the shutter is open for this much less.
    pub speed: f32,
}

/// The slowest an edit may run.
const SLOWEST: f32 = 0.02;

/// A spoken line and the parts it moves.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Speech {
    /// A mouth track (`NAME.mouth.json`), relative to `root`.
    pub track: String,
    /// The frame the line starts on (default: the shot's first frame).
    #[serde(default)]
    pub start: Option<f32>,
    /// Only models in this group talk (default: any with the parts below).
    #[serde(default)]
    pub group: Option<String>,
    /// Parts whose name starts with this are stretched to the mouth's shapes.
    #[serde(default = "mouth_part")]
    pub mouth: String,
    /// Which face shapes (morph targets) each mouth sound drives.
    #[serde(default)]
    pub shapes: Shapes,
    /// Parts that swing open like a jaw.
    #[serde(default)]
    pub jaw: Option<Jaw>,
    /// The line's 16-bit WAV for `--audio` (default: `NAME.wav` beside the track).
    #[serde(default)]
    pub sound: Option<String>,
}

fn mouth_part() -> String {
    "mouth".into()
}

/// The morph targets that each mouth sound drives, by name. A sound left out drives the
/// target with its own name, where a model has one.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shapes {
    #[serde(default)]
    pub aa: Option<Names>,
    #[serde(default)]
    pub ee: Option<Names>,
    #[serde(default)]
    pub oo: Option<Names>,
    #[serde(default)]
    pub mbp: Option<Names>,
}

impl Shapes {
    /// The target names of each sound, in the order of a mouth track's columns.
    pub fn names(&self) -> [Vec<&str>; 4] {
        [("aa", &self.aa), ("ee", &self.ee), ("oo", &self.oo), ("mbp", &self.mbp)].map(|(own, given)| match given {
            None => vec![own],
            Some(Names::One(n)) => vec![n.as_str()],
            Some(Names::Many(n)) => n.iter().map(String::as_str).collect(),
        })
    }

    /// The names the shot file gives, which must exist.
    pub fn given(&self) -> impl Iterator<Item = &str> {
        [&self.aa, &self.ee, &self.oo, &self.mbp].into_iter().flatten().flat_map(|n| match n {
            Names::One(n) => std::slice::from_ref(n),
            Names::Many(n) => n.as_slice(),
        }).map(String::as_str)
    }
}

/// One name or a list of them.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Names {
    One(String),
    Many(Vec<String>),
}

/// A jaw: parts that turn about a hinge as the mouth opens.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jaw {
    /// Parts whose name starts with this.
    #[serde(default = "jaw_part")]
    pub part: String,
    /// Degrees when wide open, for a face towards +Y (negative for one towards -Y).
    #[serde(default = "jaw_open")]
    pub open: f32,
    /// A point on the hinge, Z up, in the mesh's own space (default: the parts' top edge at the back).
    #[serde(default)]
    pub hinge: Option<V3>,
}

fn jaw_part() -> String {
    "jaw".into()
}

fn jaw_open() -> f32 {
    20.0
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct World {
    /// Display sRGB colour (constant or keyed). Keyed, the whole sky is tinted by
    /// the ratio of the colour at each frame to its colour on the first frame.
    #[serde(default)]
    pub color: Option<Track>,
    /// An equirectangular image (Z up, +X at the centre column), relative to `root`: a PNG,
    /// or a Radiance `.hdr`, whose sun and lamps keep their true brightness.
    #[serde(default)]
    pub image: Option<String>,
    /// Degrees the image is turned about Z, from +X towards +Y.
    #[serde(default)]
    pub turn: f32,
    /// Multiplies the colour or image.
    #[serde(default = "one")]
    pub strength: f32,
    /// Noise clouds added over the colour or image.
    #[serde(default)]
    pub nebula: Vec<Nebula>,
    #[serde(default)]
    pub stars: Option<Stars>,
    /// Linear ambient light (constant or keyed); defaults to the world's average colour,
    /// following the `color` tint.
    #[serde(default)]
    pub ambient: Option<Track>,
    /// A clear daylight sky, and the sun that goes with it.
    #[serde(default)]
    pub daylight: Option<Daylight>,
    /// How far the soft light follows the sky, 0..=1. At 0 it is the same from every side; at 1
    /// each surface takes it from the part of the sky it faces, and metals mirror the sky.
    #[serde(default)]
    pub sky_light: f32,
}

/// The sky for a height of the sun, scattered by air, dust and ozone, and that sun as a light.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Daylight {
    /// Degrees of the sun above the horizon.
    pub elevation: f32,
    /// Degrees of the sun about Z, from +X towards +Y.
    #[serde(default)]
    pub azimuth: f32,
    /// The sun's irradiance before the air takes its share; the sky scales with it.
    #[serde(default = "five")]
    pub strength: f32,
    /// Dust in the air: 0 none, 1 a clear day, 5 a hazy one.
    #[serde(default = "one")]
    pub dust: f32,
    /// Linear colour of the ground below the horizon.
    #[serde(default = "ground")]
    pub ground: V3,
    /// Whether the sun shines, or only its sky.
    #[serde(default = "yes")]
    pub sun: bool,
}

fn five() -> f32 {
    5.0
}

fn ground() -> V3 {
    [0.2; 3]
}

fn one() -> f32 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nebula {
    /// Noise frequency over the unit sphere of directions.
    pub scale: f32,
    /// Linear RGB at full density.
    pub color: V3,
    /// Noise value where the cloud starts and where it is full (0..1).
    #[serde(default = "nebula_ramp")]
    pub ramp: [f32; 2],
    #[serde(default = "nebula_octaves")]
    pub octaves: u32,
    #[serde(default)]
    pub seed: u32,
}

fn nebula_ramp() -> [f32; 2] {
    [0.42, 0.75]
}

fn nebula_octaves() -> u32 {
    6
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stars {
    pub count: usize,
    /// Linear brightness of the brightest stars.
    #[serde(default = "star_brightness")]
    pub brightness: f32,
    #[serde(default)]
    pub seed: u32,
}

fn star_brightness() -> f32 {
    2.5
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Light {
    /// `sun` (parallel rays), `point` or `spot` (a point light within a cone).
    #[serde(default = "sun", rename = "type")]
    pub kind: String,
    /// Sun or spot orientation as XYZ Euler degrees; it shines down its local -Z (as in Blender).
    #[serde(default)]
    pub rot: Option<Track>,
    /// The direction the light travels; the alternative to `rot`.
    #[serde(default)]
    pub dir: Option<Track>,
    /// Spot: full cone angle in degrees (Blender's Spot Size), constant or keyed.
    /// Sun: degrees its disc spans, which softens shadows in the photoreal style
    /// (Blender's Angle; default 0.53).
    #[serde(default)]
    pub angle: Option<Scalar>,
    /// Point or spot: the lamp's radius in metres, which softens shadows in the photoreal style (0.03).
    #[serde(default)]
    pub radius: Option<Scalar>,
    /// Spot: share of the cone, 0..1, over which the edge softens (Blender's Blend).
    #[serde(default)]
    pub blend: Option<Scalar>,
    /// Point or spot: metres beyond which the light falls smoothly to nothing (none by default).
    #[serde(default)]
    pub range: Option<Scalar>,
    /// Point or spot light position (in `group` space if given; a spot's aim turns with the group).
    #[serde(default)]
    pub pos: Option<Track>,
    #[serde(default)]
    pub group: Option<String>,
    /// Linear RGB (constant or keyed).
    #[serde(default = "white_track")]
    pub color: Track,
    /// Sun: irradiance (Blender's Strength, W/m^2). Point: power in W (Blender's Power). Constant or keyed.
    pub energy: Scalar,
    /// Shadow-mapped shadows. Suns and spots cast them unless this is false;
    /// point lights only when it is true (a cube of six maps each).
    #[serde(default)]
    pub shadow: Option<bool>,
}

fn sun() -> String {
    "sun".into()
}

fn white_track() -> Track {
    Track::Const([1.0; 3])
}

fn white() -> V3 {
    [1.0; 3]
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shadows {
    /// Shadow map resolution per sun.
    #[serde(default = "shadow_size")]
    pub size: usize,
    /// Shadows cover the view out to this distance from the camera.
    #[serde(default = "shadow_distance")]
    pub distance: f32,
    /// Shadow map resolution per spot light, and per face of a point light's cube.
    #[serde(default = "local_shadow_size")]
    pub local_size: usize,
}

impl Default for Shadows {
    fn default() -> Self {
        Shadows { size: shadow_size(), distance: shadow_distance(), local_size: local_shadow_size() }
    }
}

fn local_shadow_size() -> usize {
    1024
}

fn shadow_size() -> usize {
    2048
}

fn shadow_distance() -> f32 {
    120.0
}

fn linear() -> String {
    "linear".into()
}

fn one_sample() -> usize {
    1
}

fn sampled() -> String {
    "samples".into()
}

fn adaptive() -> String {
    "adaptive".into()
}

fn default_fps() -> f32 {
    30.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    /// A `.glb` path; each named node becomes a part with its materials and UVs.
    pub glb: String,
    /// The group whose transform the model's parts follow.
    #[serde(default)]
    pub group: Option<String>,
    /// PBR image maps for this model's materials.
    #[serde(default)]
    pub textures: Option<Textures>,
    /// Play one of the model's animations: skinned meshes follow their joints
    /// and other meshes their nodes, re-posed every frame.
    #[serde(default)]
    pub clip: Option<ClipRef>,
    /// Or several, one after the other, each from its own `start`.
    #[serde(default)]
    pub clips: Vec<ClipRef>,
}

impl Model {
    /// What the model plays, in order.
    pub fn plays(&self) -> &[ClipRef] {
        self.clip.as_ref().map_or(&self.clips, std::slice::from_ref)
    }
}

/// Which animation in a `.glb` to play, from when and how fast.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipRef {
    /// The animation's name (default: the first in the file).
    #[serde(default)]
    pub name: Option<String>,
    /// The frame its time 0 falls on (default: the shot's first frame).
    #[serde(default)]
    pub start: Option<f32>,
    /// Clip seconds per second of film.
    #[serde(default = "one")]
    pub speed: f32,
    /// Play it again from the start (default), or hold the last pose.
    #[serde(default = "yes", rename = "loop")]
    pub looped: bool,
    /// Let the bones listed in the model's `.springs.json` swing behind the clip.
    #[serde(default)]
    pub springs: Option<Springs>,
    /// Frames in which it takes over from the clip before it in `clips`.
    #[serde(default)]
    pub blend: f32,
}

/// What acts on a model's spring bones besides their own stiffness, drag and gravity.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Springs {
    /// Bones that cloth and hair stay outside of.
    #[serde(default)]
    pub colliders: Vec<Collider>,
    /// Height in the model's space that nothing swings below, metres.
    #[serde(default)]
    pub floor: Option<f32>,
    /// Steady push, Z up, in the units of a spring's gravity.
    #[serde(default)]
    pub wind: V3,
    /// Share of the wind that comes and goes.
    #[serde(default)]
    pub gust: f32,
}

/// A capsule from bone `bone`'s head to bone `to`'s (default: a ball at the head).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Collider {
    pub bone: String,
    #[serde(default)]
    pub to: Option<String>,
    pub radius: f32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Textures {
    /// Directory of the maps, relative to `root`.
    pub dir: String,
    /// File name with `{mat}` and `{channel}` (`baseColor`, `roughness`, `metallic`, `normal`, `ambientOcclusion`).
    #[serde(default = "tex_pattern")]
    pub pattern: String,
    /// Materials to leave untextured.
    #[serde(default)]
    pub skip: Vec<String>,
    /// Multiply in the `ambientOcclusion` map too.
    #[serde(default)]
    pub ao: bool,
    /// Glow with the `emissive` map (sRGB), times the material's emissive strength.
    #[serde(default)]
    pub emissive: bool,
}

fn tex_pattern() -> String {
    "mesh_{mat}_{channel}.png".into()
}

/// Procedural surface detail for a material: two-tone noise colour and bump.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Procedural {
    /// Noise frequency per metre for colour and coarse bumps.
    #[serde(default = "proc_scale")]
    pub scale: f32,
    /// Frequency of the fine bump layer.
    #[serde(default = "proc_detail")]
    pub detail_scale: f32,
    /// Bump strength (0 = flat).
    #[serde(default = "proc_bump")]
    pub bump: f32,
    /// Linear colours at low and high noise; omit to keep the material colour.
    #[serde(default)]
    pub colors: Option<[V3; 2]>,
    #[serde(default = "proc_octaves")]
    pub octaves: u32,
    /// `object`: noise over the part's bounds scaled to 0..1 (Blender's Generated
    /// coordinates), so `scale` counts features across the part. `world`: per metre.
    #[serde(default = "proc_space")]
    pub space: String,
    /// Push vertices out from the part's centre by noise, up to this many metres
    /// (applied once at load; a rough stand-in for Blender's Displace modifier).
    #[serde(default)]
    pub displace: f32,
    /// `noise` (two-tone fBm), `bands`: stripes along `axis` warped by noise,
    /// like Blender's Wave texture in Bands mode (`scale` matches its Scale), or
    /// `cells`: Voronoi cells, each its own mix of `colors`, with cracks between them.
    #[serde(default = "proc_pattern")]
    pub pattern: String,
    /// Cells: linear colour of the cracks (default: a quarter of the first colour).
    #[serde(default)]
    pub crack: Option<V3>,
    /// Cells: crack width as a share of a cell.
    #[serde(default = "crack_width")]
    pub crack_width: f32,
    /// Cells: how deep the cracks are in the bump (0 = flat), on the scale of the noise.
    #[serde(default = "crack_depth")]
    pub crack_depth: f32,
    /// Band axis: `x`, `y` or `z`.
    #[serde(default = "proc_axis")]
    pub axis: String,
    /// How far noise bends the bands (Blender's Distortion).
    #[serde(default)]
    pub distortion: f32,
}

fn crack_width() -> f32 {
    0.05
}
fn crack_depth() -> f32 {
    0.6
}

fn proc_pattern() -> String {
    "noise".into()
}
fn proc_axis() -> String {
    "z".into()
}

fn proc_space() -> String {
    "object".into()
}

fn proc_scale() -> f32 {
    3.0
}
fn proc_detail() -> f32 {
    14.0
}
fn proc_bump() -> f32 {
    0.8
}
fn proc_octaves() -> u32 {
    5
}

/// Per-material changes, by material name.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatOverride {
    #[serde(default)]
    pub procedural: Option<Procedural>,
    /// Display sRGB colour (constant or keyed).
    #[serde(default)]
    pub color: Option<Track>,
    #[serde(default)]
    pub roughness: Option<f32>,
    #[serde(default)]
    pub metallic: Option<f32>,
    #[serde(default)]
    pub alpha: Option<f32>,
    /// Glass, 0..1, in place of the model's (photoreal style).
    #[serde(default)]
    pub transmission: Option<f32>,
    /// Index of refraction, in place of the model's (photoreal style).
    #[serde(default)]
    pub ior: Option<f32>,
    /// `"opaque"`, `"mask"` or `"blend"`: how the base colour image's alpha is
    /// used, in place of the model's `alphaMode`.
    #[serde(default)]
    pub alpha_mode: Option<String>,
    /// In `mask` mode, the image alpha below which there is a hole.
    #[serde(default)]
    pub alpha_cutoff: Option<f32>,
    /// Linear emissive colour.
    #[serde(default)]
    pub emissive: Option<V3>,
    /// Multiplies the emissive colour, the shot's or the model's own (constant or keyed).
    #[serde(default)]
    pub emissive_strength: Option<Scalar>,
    /// Alpha that ramps along one axis of each part's bounds (draws blended).
    #[serde(default)]
    pub fade: Option<Fade>,
    /// Weathering laid over the colour: streaks and grime.
    #[serde(default)]
    pub wear: Option<Wear>,
    /// Lines at even heights, as on a map.
    #[serde(default)]
    pub contours: Option<Contours>,
    /// Short fibres standing on it, as on a soft toy (default style).
    #[serde(default)]
    pub fuzz: Option<crate::fuzz::Fuzz>,
    /// Photo textures tiled over the surface; the first is the bottom one.
    #[serde(default)]
    pub tiles: Vec<Tile>,
}

/// A set of photo textures laid over a surface at its real size, projected along the
/// axes of the part, so the model needs no UVs. Colours multiply what is underneath;
/// roughness and metalness come from the lowest set that has them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tile {
    /// Folder with the images, named as ambientCG and Poly Haven do; or, as in
    /// `mat(texture=)`, a built-in surface (`wood`), a `.tcgraph` recipe or one image.
    pub from: std::path::PathBuf,
    /// Metres one tile covers. Unset: what a recipe states, else 1. Set once a scene is loaded.
    #[serde(default)]
    pub size: Option<f32>,
    /// Shifts a recipe's random patterns.
    #[serde(default)]
    pub seed: u32,
    /// Width a recipe is cooked at, in pixels.
    #[serde(default)]
    pub texture_size: Option<usize>,
    /// Display sRGB colour, for a recipe that has one to choose; others are multiplied by it.
    #[serde(default)]
    pub color: Option<V3>,
    /// How deep the normal map looks, 1 as photographed.
    #[serde(default = "one")]
    pub bump: f32,
    /// Metres from the highest to the lowest point of the height image: the view moves into
    /// its pits and, in the photoreal style, its ridges cast shadows (0 = flat).
    #[serde(default)]
    pub depth: f32,
    /// Turn on the surface, degrees.
    #[serde(default)]
    pub angle: f32,
    /// Linear factor for the colour image; may be above 1.
    #[serde(default = "white")]
    pub tint: V3,
    /// How much colour the colour image keeps before `tint`, 0 (grey)..=1.
    #[serde(default = "one")]
    pub saturation: f32,
}

impl Tile {
    /// Whether `other` is made of the very same images.
    pub(crate) fn same_images(&self, other: &Tile) -> bool {
        let key = |t: &Tile| (t.from.clone(), t.seed, t.texture_size, t.color.map(|c| c.map(f32::to_bits)));
        key(self) == key(other)
    }

    /// Metres one tile covers.
    pub(crate) fn across(&self) -> f32 {
        self.size.unwrap_or(1.0)
    }
}

/// Weathering over a material's colour, after its textures and procedural:
/// streaks running down steep faces and grime rising from the ground, both
/// broken up by noise. Worn areas lose their metal look.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wear {
    /// Linear colour of the wear (rust, soot, mud).
    pub color: V3,
    /// How much of a steep face the streaks cover, 0..=1 (0 = none).
    #[serde(default)]
    pub streaks: f32,
    /// Streaks per metre across a face.
    #[serde(default = "wear_streak_scale")]
    pub streak_scale: f32,
    /// World heights `[full, none]`: grime covers all below the first and
    /// nothing above the second, with a ragged edge between. The higher one first turns it
    /// round: dirt that runs down from the top.
    #[serde(default)]
    pub grime: Option<[f32; 2]>,
    /// Dirt gathers where something else is nearer than this, in metres: along seams, in
    /// corners and grooves (photoreal style; 0 = none).
    #[serde(default)]
    pub corners: f32,
    /// Roughness where worn (default: the material's own).
    #[serde(default)]
    pub roughness: Option<f32>,
    /// How far the worn colour replaces the surface's, 0..=1.
    #[serde(default = "one")]
    pub strength: f32,
}

/// Lines on a surface at even steps of height, a set number of pixels wide.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contours {
    /// Metres from one line to the next.
    pub every: f32,
    /// A height that has a bolder line; the others count from it.
    #[serde(default)]
    pub from: f32,
    #[serde(default = "contour_axis")]
    pub axis: String,
    /// Pixels wide.
    #[serde(default = "contour_width")]
    pub width: f32,
    /// Every how many lines one is bolder (0 = none), and how wide that is (default: twice `width`).
    #[serde(default = "contour_bold")]
    pub bold_every: u32,
    #[serde(default)]
    pub bold_width: Option<f32>,
    /// Display sRGB.
    #[serde(default)]
    pub color: V3,
    /// How far the lines replace the surface's colour, constant or keyed.
    #[serde(default = "contour_strength")]
    pub strength: Scalar,
    /// `world` heights, or heights of the model itself (`object`), which move with it.
    #[serde(default = "contour_space")]
    pub space: String,
}

fn contour_axis() -> String {
    "z".into()
}
fn contour_width() -> f32 {
    1.5
}
fn contour_bold() -> u32 {
    5
}
fn contour_strength() -> Scalar {
    Scalar::Const(1.0)
}
fn contour_space() -> String {
    "world".into()
}

fn wear_streak_scale() -> f32 {
    3.0
}

/// A patch of colour projected along `dir` onto the opaque surfaces within
/// `depth` of `pos` that face it, with a soft, ragged elliptical edge.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decal {
    /// Centre, world metres.
    pub pos: V3,
    /// Half-widths across the patch, metres.
    pub radius: [f32; 2],
    /// The way it projects (default straight down).
    #[serde(default = "decal_dir")]
    pub dir: V3,
    /// Turn about `dir`, degrees.
    #[serde(default)]
    pub angle: f32,
    /// How far in front of and behind `pos` it reaches, metres.
    #[serde(default = "decal_depth")]
    pub depth: f32,
    /// Linear colour.
    pub color: V3,
    /// Opacity at the centre, 0..=1.
    #[serde(default = "one")]
    pub alpha: f32,
    /// Share of the radius over which the edge fades, 0..=1.
    #[serde(default = "decal_soft")]
    pub soft: f32,
    /// How far noise pushes the edge in and out, as a share of the radius.
    #[serde(default = "decal_ragged")]
    pub ragged: f32,
    /// Roughness under the patch (default: the surface's own); oil is low.
    #[serde(default)]
    pub roughness: Option<f32>,
    /// Picks the edge shape.
    #[serde(default)]
    pub seed: u32,
    /// The frame it appears on (default: always there).
    #[serde(default)]
    pub from: Option<f32>,
    /// Metres the surface looks pressed in at the centre, as a footprint in snow; only
    /// the shading changes. Negative stands out.
    #[serde(default)]
    pub dent: f32,
}

fn decal_dir() -> V3 {
    [0.0, 0.0, -1.0]
}
fn decal_depth() -> f32 {
    0.5
}
fn decal_soft() -> f32 {
    0.3
}
fn decal_ragged() -> f32 {
    0.25
}

/// A seeded particle emitter. Puffs are born `rate` per frame over `frames`,
/// leave at `velocity` (plus up to `spread` either way on each axis), are pulled
/// towards `wind` by `drag`, rise by `lift`, swirl by `turbulence`, and change
/// size, opacity and colour from birth to the end of their `life`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Emitter {
    /// Where puffs are born, world metres (or in `group`'s space).
    pub pos: V3,
    /// A group the emitter rides; each puff starts where it was at its birth.
    #[serde(default)]
    pub group: Option<String>,
    /// First and last frame of births.
    pub frames: [f32; 2],
    /// Births per frame.
    pub rate: f32,
    /// Frames each puff lives.
    pub life: f32,
    /// Starting velocity, metres per second (turns with `group`).
    #[serde(default)]
    pub velocity: V3,
    /// Random extra velocity, up to this many metres per second on each axis.
    #[serde(default)]
    pub spread: f32,
    /// Puffs start up to this far from `pos` on each axis, metres.
    #[serde(default)]
    pub radius: Extent,
    /// Air velocity, metres per second, that drag carries puffs towards.
    #[serde(default)]
    pub wind: V3,
    /// How fast puffs take on the wind, per second.
    #[serde(default = "one")]
    pub drag: f32,
    /// Upward acceleration, metres per second squared (negative falls).
    #[serde(default)]
    pub lift: f32,
    /// Swirl, metres per second, growing with age.
    #[serde(default)]
    pub turbulence: f32,
    /// Puff radius at birth and at death, metres.
    pub size: [f32; 2],
    /// Opacity at birth and at death.
    #[serde(default = "emitter_alpha")]
    pub alpha: [f32; 2],
    /// Linear colour at birth and at death.
    #[serde(default = "emitter_color")]
    pub color: [V3; 2],
    /// Self-glow: the colour times this is added to the light (fire, sparks).
    #[serde(default)]
    pub glow: f32,
    /// Pictures to draw the puffs with, instead of soft discs.
    #[serde(default)]
    pub sheet: Option<PuffSheet>,
    #[serde(default)]
    pub seed: u32,
}

/// A sheet of pictures (a flipbook) that puffs are drawn with. Its brightness
/// is evened out to 1 on average, so `color` still sets the colour.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PuffSheet {
    /// A PNG with transparency, relative to `root`.
    pub image: String,
    /// Columns and rows of pictures, read left to right and down.
    #[serde(default = "one_picture")]
    pub grid: [u32; 2],
    /// Pictures shown per frame of film, going round from a random one.
    /// Without it each puff runs through the sheet once in its life; 0 holds one random picture.
    #[serde(default)]
    pub play: Option<f32>,
    /// Each puff is turned by up to this many degrees either way.
    #[serde(default)]
    pub turn: f32,
    /// Whether half of the puffs are mirrored.
    #[serde(default = "yes")]
    pub mirror: bool,
}

fn one_picture() -> [u32; 2] {
    [1, 1]
}

/// How far something reaches from its centre: the same each way, or per axis.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(untagged)]
pub enum Extent {
    Each(f32),
    Axes(V3),
}

impl Default for Extent {
    fn default() -> Self {
        Extent::Each(0.0)
    }
}

impl Extent {
    pub fn axes(self) -> V3 {
        match self {
            Extent::Each(r) => [r; 3],
            Extent::Axes(v) => v,
        }
    }
}

fn emitter_alpha() -> [f32; 2] {
    [0.5, 0.0]
}
fn emitter_color() -> [V3; 2] {
    [[0.5; 3]; 2]
}

/// `alpha` goes from `from[1]` at `from[0]` to `to[1]` at `to[0]`, where positions
/// are 0..1 across the part's bounds on `axis` (`x`, `y` or `z`), held outside.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fade {
    pub axis: String,
    pub from: [f32; 2],
    pub to: [f32; 2],
}

impl Fade {
    pub fn at(&self, p: V3, part: &crate::Part) -> f32 {
        let a = match self.axis.as_str() {
            "y" => 1,
            "z" => 2,
            _ => 0,
        };
        let u = (p[a] - part.lo[a]) / (part.hi[a] - part.lo[a]).max(1e-6);
        let span = self.to[0] - self.from[0];
        let s = if span.abs() < 1e-6 { 1.0 } else { ((u - self.from[0]) / span).clamp(0.0, 1.0) };
        self.from[1] + (self.to[1] - self.from[1]) * s
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    #[serde(default)]
    pub loc: Option<Track>,
    /// XYZ Euler angles in degrees (Blender's default rotation mode).
    #[serde(default)]
    pub rot: Option<Track>,
    /// Uniform scale about the group's origin (its pivot), constant or keyed. Inherited by children.
    #[serde(default)]
    pub scale: Option<Scalar>,
    /// Shown or hidden: `true`/`false`, or `[[frame, bool], ...]` steps (each holds until the next).
    /// Hidden groups draw nothing and cast no shadow. Inherited by children.
    #[serde(default)]
    pub visible: Option<Flag>,
    /// Opacity multiplied into every material of the group's models, constant or keyed.
    /// Below 1 the group draws blended; below 0.5 it stops casting shadows. Inherited by children.
    #[serde(default)]
    pub alpha: Option<Scalar>,
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraCut {
    pub start: i32,
    /// Focal length in mm on a 36 mm sensor (fit to the longer image side, as
    /// Blender's Auto), constant or keyed for a zoom.
    #[serde(default)]
    pub lens: Option<Scalar>,
    /// Vertical field of view in degrees, constant or keyed; the alternative to `lens`.
    #[serde(default)]
    pub fov_y: Option<Scalar>,
    pub eye: Track,
    /// The point looked at. Without one, `target_group`'s origin.
    #[serde(default)]
    pub target: Option<Track>,
    #[serde(default)]
    pub target_group: Option<String>,
    /// `eye` and `target` are in this group's space.
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "default_up")]
    pub up: V3,
    /// Degrees the camera turns about its view direction, constant or keyed:
    /// positive tips its top to the left, so the picture turns clockwise.
    #[serde(default)]
    pub roll: Option<Scalar>,
    /// Near and far clip distances.
    #[serde(default = "default_clip")]
    pub clip: [f32; 2],
    /// Distance in focus, metres, constant or keyed (depth of field).
    #[serde(default)]
    pub focus: Option<Scalar>,
    /// Lens opening's diameter in metres, constant or keyed; 0 or absent = all sharp.
    #[serde(default)]
    pub aperture: Option<Scalar>,
    /// Hand-held or impact wobble on top of the keyed camera.
    #[serde(default)]
    pub shake: Option<Shake>,
}

/// Camera shake: smooth noise in time that turns the view and moves the eye.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shake {
    /// Typical turn in degrees (yaw and pitch; roll gets half), constant or keyed.
    #[serde(default = "zero")]
    pub angle: Scalar,
    /// Typical eye movement in metres, constant or keyed.
    #[serde(default = "zero")]
    pub offset: Scalar,
    /// Wobbles per second.
    #[serde(default = "shake_speed")]
    pub speed: f32,
    /// Blows as `[frame, degrees]`: each jolts the view and rings out in half a second.
    #[serde(default)]
    pub kicks: Vec<[f32; 2]>,
    #[serde(default)]
    pub seed: u32,
}

fn shake_speed() -> f32 {
    2.0
}

/// Gradient noise in one dimension, about -1..1, smooth in `t`.
fn noise1(t: f32, seed: u32) -> f32 {
    let i = t.floor();
    let u = t - i;
    let grad = |k: f32| {
        let mut h = (k as i32 as u32).wrapping_mul(0x9E37_79B1) ^ seed.wrapping_mul(0x85EB_CA77);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^= h >> 12;
        (h & 0xFFFF) as f32 / 32767.5 - 1.0
    };
    let (a, b) = (grad(i) * u, grad(i + 1.0) * (u - 1.0));
    let s = u * u * u * (u * (u * 6.0 - 15.0) + 10.0);
    2.0 * (a + (b - a) * s)
}

impl Shake {
    /// Yaw, pitch and roll (radians) and the eye's right, up and forward
    /// offsets (metres) at frame time `f`.
    pub fn at(&self, f: f32, fps: f32) -> ([f32; 3], [f32; 3]) {
        let t = f / fps.max(1e-3) * self.speed;
        // Two octaves per channel, each channel its own seed.
        let n = |c: u32| {
            let s = self.seed.wrapping_mul(16).wrapping_add(c);
            (noise1(t, s) + 0.5 * noise1(2.13 * t + 17.0, s ^ 0x5bd1)) / 1.5
        };
        let (a, o) = (self.angle.at(f).to_radians(), self.offset.at(f));
        let mut turn = [a * n(0), a * n(1), 0.5 * a * n(2)];
        for (i, &[at, degrees]) in self.kicks.iter().enumerate() {
            let s = (f - at) / fps.max(1e-3);
            if (0.0..0.8).contains(&s) {
                let ring = degrees.to_radians() * (-6.5 * s).exp() * (std::f32::consts::TAU * 6.0 * s).sin();
                // Mostly up and down, leaning a different way each time.
                let lean = 2.4 * i as f32 + self.seed as f32;
                turn[0] += 0.5 * lean.sin() * ring;
                turn[1] += ring;
                turn[2] += 0.4 * lean.cos() * ring;
            }
        }
        (turn, [o * n(3), o * n(4), o * n(5)])
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ao {
    /// World radius within which surfaces shade each other, metres.
    #[serde(default = "ao_radius")]
    pub radius: f32,
    #[serde(default = "one")]
    pub strength: f32,
    /// Depth samples per pixel and sub-frame.
    #[serde(default = "ao_samples")]
    pub samples: usize,
    /// Share of the occlusion that also darkens direct light (ambient always gets all of it).
    #[serde(default = "ao_direct")]
    pub direct: f32,
}

fn ao_radius() -> f32 {
    0.5
}
fn ao_samples() -> usize {
    8
}
fn ao_direct() -> f32 {
    0.3
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fog {
    /// Display sRGB, constant or keyed.
    pub color: Track,
    /// Extinction per metre at height `base`, constant or keyed.
    pub density: Scalar,
    #[serde(default)]
    pub base: f32,
    /// Metres of height over which the density falls by e; 0 = the same at every height.
    #[serde(default)]
    pub falloff: f32,
    /// Clear air in front of the camera, metres.
    #[serde(default)]
    pub start: f32,
    /// How far away the background counts as being.
    #[serde(default = "sky_distance")]
    pub sky_distance: f32,
    /// Scattering per metre around point lights: halos in thick air. Constant or keyed.
    #[serde(default = "zero")]
    pub glow: Scalar,
    /// How much of the suns' light the fog scatters towards the camera, with shafts
    /// between their shadows: 1 = as thick white mist would, 0 = none. Constant or keyed.
    #[serde(default = "zero")]
    pub sun: Scalar,
    /// How strongly that light keeps going forwards: 0 = the same every way, towards 1 =
    /// only bright when looking into the sun.
    #[serde(default = "forwards")]
    pub forwards: f32,
}

fn forwards() -> f32 {
    0.6
}

fn sky_distance() -> f32 {
    1000.0
}

fn default_up() -> V3 {
    [0.0, 0.0, 1.0]
}

fn default_clip() -> [f32; 2] {
    [0.1, 2000.0]
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cull {
    pub prefix: String,
    pub radius: f32,
    pub segments: Vec<[V3; 2]>,
}

/// A constant vector, or `[[frame, [x, y, z]], ...]` keys (see [`Keys`]).
#[derive(Clone, Debug)]
pub enum Track {
    Const(V3),
    Keys(Keys<V3>),
}

/// A constant number, or `[[frame, value], ...]` keys (see [`Keys`]).
#[derive(Debug, Clone)]
pub enum Scalar {
    Const(f32),
    Keys(Keys<f32>),
}

impl<'de> Deserialize<'de> for Track {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        match serde_json::from_value::<V3>(v.clone()) {
            Ok(c) => Ok(Track::Const(c)),
            Err(_) => Keys::from_value(&v, "[x, y, z]").map(Track::Keys).map_err(serde::de::Error::custom),
        }
    }
}

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        match v.as_f64() {
            Some(c) => Ok(Scalar::Const(c as f32)),
            None => Keys::from_value(&v, "a number").map(Scalar::Keys).map_err(serde::de::Error::custom),
        }
    }
}

/// How a value travels from one key to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ease {
    /// A straight line (the default).
    #[default]
    Linear,
    /// A curve through the neighbouring keys, like Blender's automatic Bezier
    /// handles: flat at the ends and at turning points, and never past a key.
    Smooth,
    /// Slow out of this key and slow into the next.
    Ease,
    /// Hold this key's value until the next.
    Step,
}

impl Ease {
    fn parse(v: &serde_json::Value) -> Result<Ease, String> {
        match v.as_str() {
            Some("linear") => Ok(Ease::Linear),
            Some("smooth") => Ok(Ease::Smooth),
            Some("ease") => Ok(Ease::Ease),
            Some("step") => Ok(Ease::Step),
            _ => Err(format!("unknown ease {v} (linear, smooth, ease or step)")),
        }
    }
}

/// Keys at frames, held outside their range. Each is `[frame, value]`, or
/// `[frame, value, "smooth"]` to say how it travels to the next one. The whole
/// list may be given as `{"ease": "smooth", "keys": [...]}`, which sets the
/// ease of every key that has none of its own.
#[derive(Debug, Clone)]
pub struct Keys<T> {
    pub keys: Vec<(f32, T, Ease)>,
}

impl<T: serde::de::DeserializeOwned> Keys<T> {
    fn from_value(v: &serde_json::Value, what: &str) -> Result<Self, String> {
        let shape = format!("expected {what}, or keys [[frame, {what}], ...] or {{\"ease\": ..., \"keys\": [...]}}");
        let (list, ease) = match v {
            serde_json::Value::Array(list) => (list, Ease::Linear),
            serde_json::Value::Object(o) => {
                if let Some(k) = o.keys().find(|k| *k != "ease" && *k != "keys") {
                    return Err(format!("unknown field `{k}` in keys; {shape}"));
                }
                let ease = o.get("ease").map_or(Ok(Ease::Linear), Ease::parse)?;
                match o.get("keys") {
                    Some(serde_json::Value::Array(list)) => (list, ease),
                    _ => return Err(shape),
                }
            }
            _ => return Err(shape),
        };
        let keys: Vec<(f32, T, Ease)> = list
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let bad = || format!("key {i}: expected [frame, {what}] or [frame, {what}, ease], found {k}");
                let parts = k.as_array().filter(|p| (2..=3).contains(&p.len())).ok_or_else(bad)?;
                let f = parts[0].as_f64().ok_or_else(bad)? as f32;
                let value = serde_json::from_value(parts[1].clone()).map_err(|_| bad())?;
                let ease = match parts.get(2) {
                    Some(e) => Ease::parse(e).map_err(|e| format!("key {i}: {e}"))?,
                    None => ease,
                };
                Ok((f, value, ease))
            })
            .collect::<Result<_, String>>()?;
        if keys.is_empty() {
            return Err(format!("keys need at least one [frame, {what}] entry"));
        }
        if keys.windows(2).any(|w| w[1].0 < w[0].0) {
            return Err("keys must be listed in increasing frame order".to_string());
        }
        Ok(Keys { keys })
    }
}

/// A keyable value, worked on one component at a time.
pub trait Keyed: Copy {
    fn get(&self, i: usize) -> f32;
    fn from_fn(f: impl FnMut(usize) -> f32) -> Self;
    const N: usize;
}

impl Keyed for f32 {
    fn get(&self, _: usize) -> f32 {
        *self
    }
    fn from_fn(mut f: impl FnMut(usize) -> f32) -> Self {
        f(0)
    }
    const N: usize = 1;
}

impl Keyed for V3 {
    fn get(&self, i: usize) -> f32 {
        self[i]
    }
    fn from_fn(f: impl FnMut(usize) -> f32) -> Self {
        std::array::from_fn(f)
    }
    const N: usize = 3;
}

impl<T: Keyed> Keys<T> {
    /// The value at frame `f`; `None` without keys.
    pub fn at(&self, f: f32) -> Option<T> {
        let keys = &self.keys;
        let first = keys.first()?;
        if f <= first.0 {
            return Some(first.1);
        }
        for (i, w) in keys.windows(2).enumerate() {
            let (a, b) = (&w[0], &w[1]);
            if f <= b.0 {
                let t = if b.0 > a.0 { (f - a.0) / (b.0 - a.0) } else { 1.0 };
                return Some(match a.2 {
                    Ease::Linear => T::from_fn(|c| a.1.get(c) + (b.1.get(c) - a.1.get(c)) * t),
                    Ease::Step => a.1,
                    Ease::Ease => {
                        let s = t * t * (3.0 - 2.0 * t);
                        T::from_fn(|c| a.1.get(c) + (b.1.get(c) - a.1.get(c)) * s)
                    }
                    Ease::Smooth => {
                        let h = b.0 - a.0;
                        let (ma, mb) = (self.slope(i), self.slope(i + 1));
                        let (t2, t3) = (t * t, t * t * t);
                        let (h00, h10, h01, h11) = (2.0 * t3 - 3.0 * t2 + 1.0, t3 - 2.0 * t2 + t, 3.0 * t2 - 2.0 * t3, t3 - t2);
                        T::from_fn(|c| h00 * a.1.get(c) + h10 * h * ma.get(c) + h01 * b.1.get(c) + h11 * h * mb.get(c))
                    }
                });
            }
        }
        keys.last().map(|k| k.1)
    }

    /// Rate of change at key `i` for a smooth curve, per frame: the slope through its
    /// neighbours, flat at the ends and where the key is a peak or a dip, and limited
    /// so that the curve between two keys never goes past either (Fritsch-Carlson).
    fn slope(&self, i: usize) -> T {
        let k = &self.keys;
        let n = k.len();
        T::from_fn(|c| {
            if i == 0 || i + 1 >= n {
                return 0.0;
            }
            let (p, q, r) = (&k[i - 1], &k[i], &k[i + 1]);
            let (h0, h1) = (q.0 - p.0, r.0 - q.0);
            if h0 <= 0.0 || h1 <= 0.0 {
                return 0.0;
            }
            let (d0, d1) = ((q.1.get(c) - p.1.get(c)) / h0, (r.1.get(c) - q.1.get(c)) / h1);
            if d0 * d1 <= 0.0 {
                return 0.0;
            }
            let m = (q.1.get(c) - p.1.get(c) + r.1.get(c) - q.1.get(c)) / (h0 + h1);
            m.clamp(-3.0 * d0.abs().min(d1.abs()), 3.0 * d0.abs().min(d1.abs()))
        })
    }
}

impl Scalar {
    pub fn at(&self, f: f32) -> f32 {
        match self {
            Scalar::Const(v) => *v,
            Scalar::Keys(k) => k.at(f).unwrap_or(0.0),
        }
    }

    pub fn is_keyed(&self) -> bool {
        matches!(self, Scalar::Keys(_))
    }

    /// The constant, or the highest key: a curve never passes a key.
    pub fn peak(&self) -> f32 {
        self.values().fold(f32::NEG_INFINITY, f32::max)
    }

    /// The constant, or every key's value.
    pub fn values(&self) -> impl Iterator<Item = f32> + '_ {
        let (one, keys) = match self {
            Scalar::Const(v) => (Some(*v), &[][..]),
            Scalar::Keys(k) => (None, &k.keys[..]),
        };
        one.into_iter().chain(keys.iter().map(|k| k.1))
    }
}

/// A constant bool, or `[[frame, bool], ...]` steps: each value holds from its frame
/// until the next key; before the first key the first value holds.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Flag {
    Const(bool),
    Keys(Vec<(f32, bool)>),
}

impl Flag {
    pub fn at(&self, f: f32) -> bool {
        match self {
            Flag::Const(v) => *v,
            Flag::Keys(keys) => keys.iter().take_while(|k| k.0 <= f).last().or(keys.first()).is_none_or(|k| k.1),
        }
    }
}

impl Track {
    pub fn is_keyed(&self) -> bool {
        matches!(self, Track::Keys(_))
    }

    pub fn at(&self, f: f32) -> V3 {
        match self {
            Track::Const(v) => *v,
            Track::Keys(k) => k.at(f).unwrap_or([0.0; 3]),
        }
    }
}

impl Shot {
    /// Why `background` will show nowhere, when the shot gives one and its `world` covers it.
    pub fn background_note(&self) -> Option<String> {
        if self.background == [0.0; 3] {
            return None;
        }
        let world = self.world.as_ref()?;
        let over = if world.image.is_some() {
            "world.image"
        } else if world.daylight.is_some() {
            "world.daylight"
        } else if world.color.as_ref()?.at(self.frames[0] as f32) != self.background {
            "world.color"
        } else {
            return None;
        };
        Some(format!("WARN: `background` is not used: `{over}` covers it. To light the set differently from its sky, set `world.ambient`."))
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=8192).contains(&self.width) || !(1..=8192).contains(&self.height) {
            return Err("width and height must each be in 1..=8192".into());
        }
        if self.style.is_some() && self.retro.is_none() && self.real.is_none() && !self.stylized {
            return Err("a shot with a style must be loaded with parse_shot or read_shot".into());
        }
        if self.frames[1] < self.frames[0] {
            return Err("frames must be [first, last] with last >= first".into());
        }
        for m in &self.models {
            if m.plays().iter().any(|c| !(c.speed.is_finite() && c.speed > 0.0)) {
                return Err(format!("model {}: clip speed must be above 0", m.glb));
            }
            if m.plays().iter().any(|c| !(c.blend.is_finite() && c.blend >= 0.0)) {
                return Err(format!("model {}: clip blend must be 0 or more frames", m.glb));
            }
            if m.clip.is_some() && !m.clips.is_empty() {
                return Err(format!("model {}: give `clip` or `clips`, not both", m.glb));
            }
            let first = self.frames[0] as f32;
            if m.clips.windows(2).any(|w| w[1].start.unwrap_or(first) <= w[0].start.unwrap_or(first)) {
                return Err(format!("model {}: each of `clips` must start later than the one before it", m.glb));
            }
        }
        for s in &self.speech {
            if s.mouth.is_empty() || s.jaw.as_ref().is_some_and(|j| j.part.is_empty() || !(-90.0..=90.0).contains(&j.open)) {
                return Err(format!("speech {}: part names must not be empty and jaw open must be in -90..=90", s.track));
            }
            if let Some(g) = s.group.as_ref().filter(|g| !self.groups.contains_key(*g)) {
                return Err(format!("speech {}: unknown group `{g}`", s.track));
            }
        }
        for (name, m) in &self.materials {
            if m.alpha_mode.as_deref().is_some_and(|v| !matches!(v, "opaque" | "mask" | "blend")) {
                return Err(format!("material {name}: alpha_mode must be opaque|mask|blend"));
            }
            if m.transmission.is_some_and(|t| !(0.0..=1.0).contains(&t)) || m.ior.is_some_and(|i| !(1.0..=3.0).contains(&i)) {
                return Err(format!("material {name}: transmission must be in 0..=1 and ior in 1..=3"));
            }
            if m.alpha_cutoff.is_some_and(|c| !(0.0..=1.0).contains(&c)) {
                return Err(format!("material {name}: alpha_cutoff must be in 0..=1"));
            }
            if let Some(pr) = &m.procedural {
                if !matches!(pr.pattern.as_str(), "noise" | "bands" | "cells") || !matches!(pr.axis.as_str(), "x" | "y" | "z") {
                    return Err(format!("material {name}: procedural pattern must be noise|bands|cells and axis x|y|z"));
                }
                if !(0.0..=0.5).contains(&pr.crack_width) || pr.crack_depth < 0.0 {
                    return Err(format!("material {name}: crack_width must be in 0..=0.5 and crack_depth at least 0"));
                }
            }
            if m.tiles.iter().any(|t| t.across() <= 0.0 || t.bump < 0.0 || !(0.0..=t.size.unwrap_or(f32::MAX)).contains(&t.depth) || t.tint.iter().any(|&c| c < 0.0) || !(0.0..=1.0).contains(&t.saturation)) {
                return Err(format!("material {name}: tiles need a size above 0, a depth from 0 to that size, a saturation from 0 to 1, and bump and tint of 0 or more"));
            }
            if let Some(f) = &m.fuzz {
                f.check().map_err(|e| format!("material {name}: {e}"))?;
            }
            if let Some(c) = &m.contours {
                if !(c.every > 0.0 && c.every.is_finite()) || !c.from.is_finite() || crate::overlay::axis(&c.axis).is_none() || !matches!(c.space.as_str(), "world" | "object") {
                    return Err(format!("material {name}: contours need `every` above 0, an axis x|y|z and a space world|object"));
                }
                if [c.width, c.bold_width.unwrap_or(1.0)].iter().any(|w| !(*w > 0.0 && *w <= 100.0)) {
                    return Err(format!("material {name}: contours must be above 0 and at most 100 pixels wide"));
                }
            }
            if let Some(w) = &m.wear {
                if !(0.0..=1.0).contains(&w.streaks) || !(0.0..=1.0).contains(&w.strength) || w.streak_scale <= 0.0 || w.corners < 0.0 {
                    return Err(format!("material {name}: wear streaks and strength must be in 0..=1, streak_scale above 0 and corners 0 or more"));
                }
                if w.grime.is_some_and(|[full, none]| full == none) {
                    return Err(format!("material {name}: wear grime is [full, none], two different heights"));
                }
            }
        }
        for (i, l) in self.lines.iter().enumerate() {
            l.check().map_err(|e| format!("lines[{i}]: {e}"))?;
        }
        for (i, l) in self.labels.iter().enumerate() {
            l.check().map_err(|e| format!("labels[{i}]: {e}"))?;
        }
        let on = self.lines.iter().map(|l| &l.group).chain(self.labels.iter().map(|l| &l.group));
        if let Some(g) = on.flatten().find(|g| !self.groups.contains_key(*g)) {
            return Err(format!("lines and labels: unknown group `{g}`"));
        }
        for (i, d) in self.decals.iter().enumerate() {
            let unit = |v: f32| (0.0..=1.0).contains(&v);
            if d.radius.iter().any(|&r| r <= 0.0) || d.depth <= 0.0 || crate::math::len(d.dir) < 1e-6 {
                return Err(format!("decal {i}: radius and depth must be above 0 and dir not zero"));
            }
            if !unit(d.alpha) || !unit(d.soft) || !unit(d.ragged) {
                return Err(format!("decal {i}: alpha, soft and ragged must be in 0..=1"));
            }
        }
        for (i, e) in self.particles.iter().enumerate() {
            if e.rate <= 0.0 || e.life <= 0.0 || e.frames[1] < e.frames[0] {
                return Err(format!("particles {i}: rate and life must be above 0 and frames [first, last]"));
            }
            if e.rate * e.life > 100_000.0 {
                return Err(format!("particles {i}: rate x life is over 100000 puffs alive at once"));
            }
            if e.size.iter().any(|&s| s < 0.0) || e.size.iter().all(|&s| s <= 0.0) || e.drag < 0.0 {
                return Err(format!("particles {i}: size must not be negative (nor both 0) and drag at least 0"));
            }
            if e.alpha.iter().any(|a| !(0.0..=1.0).contains(a)) {
                return Err(format!("particles {i}: alpha must be in 0..=1"));
            }
            if let Some(s) = &e.sheet {
                if s.grid.contains(&0) || s.grid[0] * s.grid[1] > 4096 || s.play.is_some_and(|p| p < 0.0) {
                    return Err(format!("particles {i}: sheet grid must be at least 1 by 1 (4096 pictures at most) and play at least 0"));
                }
            }
            if let Some(g) = &e.group {
                if !self.groups.contains_key(g) {
                    return Err(format!("particles {i}: unknown group `{g}`"));
                }
            }
        }
        if self.cameras.is_empty() {
            return Err("a shot needs at least one camera".into());
        }
        for c in &self.cameras {
            match (&c.lens, &c.fov_y) {
                (Some(l), None) if l.values().all(|l| l > 0.0) => {}
                (None, Some(a)) if a.values().all(|a| a > 0.0 && a < 180.0) => {}
                _ => return Err(format!("camera at frame {}: give one positive lens or fov_y (below 180)", c.start)),
            }
            if c.target.is_none() && c.target_group.is_none() {
                return Err(format!("camera at frame {}: give target or target_group", c.start));
            }
            for g in c.parent.iter().chain(&c.target_group) {
                if !self.groups.contains_key(g) {
                    return Err(format!("camera at frame {}: unknown group `{g}`", c.start));
                }
            }
        }
        for l in &self.lights {
            match l.kind.as_str() {
                "sun" if l.rot.is_some() != l.dir.is_some() => {}
                "sun" => return Err("a sun light needs one of rot or dir".into()),
                "point" if l.pos.is_some() => {}
                "point" => return Err("a point light needs pos".into()),
                "spot" if l.pos.is_some() && l.rot.is_some() != l.dir.is_some() => {}
                "spot" => return Err("a spot light needs pos and one of rot or dir".into()),
                k => return Err(format!("unknown light type `{k}` (sun, point, spot)")),
            }
            if (l.kind == "point" && l.angle.is_some()) || (l.kind != "spot" && l.blend.is_some()) {
                return Err("angle is for spot lights and suns, blend for spot lights".into());
            }
            if l.kind == "sun" && (l.range.is_some() || l.radius.is_some()) {
                return Err("range and radius are for point and spot lights".into());
            }
            if let Some(g) = &l.group {
                if !self.groups.contains_key(g) {
                    return Err(format!("light: unknown group `{g}`"));
                }
            }
        }
        if let Some(d) = self.world.as_ref().and_then(|w| w.daylight.as_ref()) {
            if !(-90.0..=90.0).contains(&d.elevation) || d.strength < 0.0 || !(0.0..=20.0).contains(&d.dust) {
                return Err("world.daylight: elevation must be in -90..=90, strength 0 or more and dust in 0..=20".into());
            }
            if self.world.as_ref().is_some_and(|w| w.image.is_some()) {
                return Err("world takes daylight or an image, not both".into());
            }
        }
        if self.world.as_ref().is_some_and(|w| !(0.0..=1.0).contains(&w.sky_light)) {
            return Err("world.sky_light must be in 0..=1".into());
        }
        if self.fog.as_ref().is_some_and(|g| !(0.0..=0.95).contains(&g.forwards)) {
            return Err("fog.forwards must be in 0..=0.95".into());
        }
        if self.real.is_some() && !self.edit.is_empty() {
            return Err("an edit does not go with the photoreal style".into());
        }
        if let Some(g) = &self.post.grade {
            if g.shadows.iter().chain(&g.highlights).any(|&c| c <= 0.0) || g.saturation < 0.0 {
                return Err("post.grade: shadows and highlights must be above 0 and saturation 0 or more".into());
            }
        }
        if !["linear", "nearest"].contains(&self.texture_filter.as_str()) {
            return Err(format!("texture_filter `{}`: expected linear or nearest", self.texture_filter));
        }
        if !(0.1..=4.0).contains(&self.post.contrast) {
            return Err("post.contrast must be in 0.1..=4".into());
        }
        if !["standard", "agx"].contains(&self.post.view.as_str()) || !["none", "punchy"].contains(&self.post.look.as_str()) {
            return Err("post.view is standard or agx; post.look is none or punchy".into());
        }
        if !(1..=256).contains(&self.samples) || !(0.0..=1.0).contains(&self.shutter) {
            return Err("samples must be in 1..=256 and shutter in 0..=1".into());
        }
        if !["samples", "smooth"].contains(&self.motion_blur.as_str()) {
            return Err("motion_blur is samples or smooth".into());
        }
        for (i, t) in self.edit.iter().enumerate() {
            if t.from < self.frames[0] as f32 || t.to > self.frames[1] as f32 + 1.0 || t.to <= t.from {
                return Err(format!("edit {i}: from and to must be frames of the shot, in order"));
            }
            if t.speed.values().any(|s| !(SLOWEST..=16.0).contains(&s)) {
                return Err(format!("edit {i}: speed must be in {SLOWEST}..=16"));
            }
        }
        if !["adaptive", "quick", "full"].contains(&self.shading.as_str()) {
            return Err("shading is adaptive, quick or full".into());
        }
        if !(16..=8192).contains(&self.shadows.size) || !(16..=8192).contains(&self.shadows.local_size) {
            return Err("shadows.size and shadows.local_size must be in 16..=8192".into());
        }
        for m in &self.models {
            if let Some(g) = &m.group {
                if !self.groups.contains_key(g) {
                    return Err(format!("model {}: unknown group `{g}`", m.glb));
                }
            }
        }
        Ok(())
    }

    /// What each written frame shows, in order, when the shot has an `edit`.
    pub fn edited(&self) -> Vec<Moment> {
        let mut out = Vec::new();
        for t in &self.edit {
            let mut at = t.from;
            while at < t.to - 1e-3 {
                let speed = t.speed.at(at).max(SLOWEST);
                out.push(Moment { cut: (at + 1e-3).floor() as i32, at, speed });
                // By the speed half a step on, so ramps come out as long either way.
                at += t.speed.at(at + 0.5 * speed).max(SLOWEST);
            }
        }
        out
    }

    /// The first and last frame to write.
    pub fn written(&self) -> [i32; 2] {
        if self.edit.is_empty() { self.frames } else { [1, self.edited().len() as i32] }
    }

    /// What written frame `f` shows.
    pub fn moment(&self, f: i32) -> Moment {
        if self.edit.is_empty() {
            return Moment { cut: f, at: f as f32, speed: 1.0 };
        }
        let all = self.edited();
        all[(f.max(1) as usize - 1).min(all.len() - 1)]
    }

    /// The world transform of group `name` at frame `f` (parents applied).
    pub fn group_xform(&self, name: &str, f: f32) -> Xform {
        let mut chain = Vec::new();
        let mut cur = Some(name);
        while let Some(n) = cur {
            if chain.len() > 32 {
                break;
            }
            let Some(g) = self.groups.get(n) else { break };
            chain.push(g);
            cur = g.parent.as_deref();
        }
        let mut out = Xform::IDENTITY;
        for g in chain.iter().rev() {
            let loc = g.loc.as_ref().map_or([0.0; 3], |t| t.at(f));
            let rot = g.rot.as_ref().map_or([0.0; 3], |t| t.at(f));
            let s = g.scale.as_ref().map_or(1.0, |t| t.at(f)).max(0.0);
            let local = Xform::from_euler_deg(loc, rot, s);
            out = compose(&out, &local);
        }
        out
    }

    /// The opacity of group `name` at frame `f`: `visible` and `alpha` multiplied up the parent chain.
    pub fn group_alpha(&self, name: &str, f: f32) -> f32 {
        let mut a = 1.0;
        let mut cur = Some(name);
        for _ in 0..33 {
            let Some(g) = cur.and_then(|n| self.groups.get(n)) else { break };
            if g.visible.as_ref().is_some_and(|v| !v.at(f)) {
                return 0.0;
            }
            a *= g.alpha.as_ref().map_or(1.0, |t| t.at(f)).clamp(0.0, 1.0);
            cur = g.parent.as_deref();
        }
        a
    }

    pub fn camera_at(&self, f: i32) -> &CameraCut {
        self.cameras
            .iter()
            .filter(|c| c.start <= f)
            .max_by_key(|c| c.start)
            .unwrap_or_else(|| {
                self.cameras
                    .iter()
                    .min_by_key(|c| c.start)
                    .expect("validate() requires a camera")
            })
    }
}

/// `a` after `b`: `p -> a(b(p))`.
pub fn compose(a: &Xform, b: &Xform) -> Xform {
    let col = |j: usize| [b.rot[0][j], b.rot[1][j], b.rot[2][j]];
    let mut rot = [[0.0; 3]; 3];
    for (i, row) in rot.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = crate::math::dot(a.rot[i], col(j));
        }
    }
    Xform { rot, scale: a.scale * b.scale, t: a.point(b.t) }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Post {
    /// `standard` (clip to sRGB) or `agx` (Blender's default filmic view).
    #[serde(default = "view_standard")]
    pub view: String,
    /// `none` or `punchy` (AgX - Punchy).
    #[serde(default = "look_none")]
    pub look: String,
    /// Stops of exposure, constant or keyed.
    #[serde(default = "zero")]
    pub exposure: Scalar,
    /// White balance: the sRGB colour of light that should come out neutral, as a
    /// photographer sets it for a warm lamp or a low sun.
    #[serde(default)]
    pub white: Option<V3>,
    /// Contrast about middle grey: 1 leaves the picture alone, above it shade deepens and lights glare.
    #[serde(default = "one")]
    pub contrast: f32,
    #[serde(default)]
    pub bloom: Option<Bloom>,
    /// Darkening towards the corners: 0 (none) to 1 (black corners), constant or keyed.
    #[serde(default = "zero")]
    pub vignette: Scalar,
    /// Lateral chromatic aberration: pixels that red and blue part at the image
    /// corners (red outwards), constant or keyed.
    #[serde(default = "zero")]
    pub chromatic: Scalar,
    /// Film grain: noise of this strength on the 0..1 display scale, strongest
    /// in the mid-tones and new every frame; constant or keyed.
    #[serde(default = "zero")]
    pub grain: Scalar,
    /// Grain size in pixels.
    #[serde(default = "one")]
    pub grain_size: f32,
    #[serde(default)]
    pub grain_seed: u32,
    #[serde(default)]
    pub flare: Option<Flare>,
    /// Colour grade, after the view transform.
    #[serde(default)]
    pub grade: Option<Grade>,
}

/// Tints dark and bright parts apart, keeping how bright they are.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grade {
    /// Colour the darks lean to; [1, 1, 1] leaves them alone.
    #[serde(default = "white")]
    pub shadows: V3,
    #[serde(default = "white")]
    pub highlights: V3,
    /// 0 = black and white, 1 = as is.
    #[serde(default = "one")]
    pub saturation: f32,
}

impl Default for Post {
    fn default() -> Self {
        Post {
            view: view_standard(),
            look: look_none(),
            exposure: zero(),
            white: None,
            contrast: 1.0,
            bloom: None,
            flare: None,
            grade: None,
            vignette: zero(),
            chromatic: zero(),
            grain: zero(),
            grain_size: 1.0,
            grain_seed: 0,
        }
    }
}

fn zero() -> Scalar {
    Scalar::Const(0.0)
}

fn view_standard() -> String {
    "standard".into()
}
fn look_none() -> String {
    "none".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bloom {
    #[serde(default = "bloom_strength")]
    pub strength: f32,
    /// Scene-linear brightness where glow starts.
    #[serde(default = "one")]
    pub threshold: f32,
    /// Pyramid depth: more levels spread the glow wider.
    #[serde(default = "bloom_levels")]
    pub levels: usize,
    #[serde(default = "white")]
    pub tint: V3,
}

/// Lens flare from the brightest spots: an anamorphic streak and ghosts.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Flare {
    /// How much light the streak gets, relative to the source.
    #[serde(default = "flare_strength")]
    pub strength: f32,
    /// Scene-linear brightness where the flare starts.
    #[serde(default = "flare_threshold")]
    pub threshold: f32,
    /// Streak half-length as a share of the image width.
    #[serde(default = "flare_length")]
    pub length: f32,
    #[serde(default = "flare_tint")]
    pub tint: V3,
    /// Strength of the ghosts mirrored through the image centre (0 for none).
    #[serde(default = "flare_ghosts")]
    pub ghosts: f32,
}

fn flare_strength() -> f32 {
    0.3
}
fn flare_threshold() -> f32 {
    4.0
}
fn flare_length() -> f32 {
    0.3
}
fn flare_tint() -> V3 {
    [0.55, 0.75, 1.0]
}
fn flare_ghosts() -> f32 {
    0.01
}

fn bloom_strength() -> f32 {
    0.6
}
fn bloom_levels() -> usize {
    6
}

#[cfg(test)]
mod tests {
    use super::{Scalar, Track};

    fn scalar(json: &str) -> Scalar {
        serde_json::from_str(json).expect("keys parse")
    }

    #[test]
    fn keys_are_linear_unless_told_otherwise() {
        let s = scalar("[[0, 0], [10, 10], [20, 0]]");
        assert_eq!(s.at(-5.0), 0.0);
        assert_eq!(s.at(5.0), 5.0);
        assert_eq!(s.at(15.0), 5.0);
        assert_eq!(s.at(30.0), 0.0);
        let t: Track = serde_json::from_str("[[1, [0, 0, 0]], [3, [2, 4, 6]]]").expect("track parses");
        assert_eq!(t.at(2.0), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn smooth_keys_pass_through_level_off_and_never_overshoot() {
        let s = scalar(r#"{"ease": "smooth", "keys": [[0, 0], [10, 10], [12, 11], [30, 0]]}"#);
        for (f, v) in [(0.0, 0.0), (10.0, 10.0), (12.0, 11.0), (30.0, 0.0)] {
            assert!((s.at(f) - v).abs() < 1e-5, "through the key at {f}");
        }
        // Flat at the first key: it starts slower than the straight line would.
        assert!(s.at(1.0) < 1.0 && s.at(1.0) > 0.0);
        // Rising keys of uneven spacing: the curve rises the whole way and stays between them.
        let mut last = s.at(0.0);
        for k in 1..=120 {
            let v = s.at(k as f32 * 0.1);
            assert!(v >= last - 1e-5 && v <= 11.0 + 1e-5, "{v} at {}", k as f32 * 0.1);
            last = v;
        }
        // The peak at 12 is flat, and nothing goes past it.
        assert!((0..=300).all(|k| s.at(k as f32 * 0.1) <= 11.0 + 1e-5));
        // Through an interior key the speed is continuous (no kink).
        let speed = |f: f32| (s.at(f + 1e-2) - s.at(f - 1e-2)) / 2e-2;
        assert!((speed(9.98) - speed(10.02)).abs() < 0.05, "{} vs {}", speed(9.98), speed(10.02));
    }

    #[test]
    fn ease_and_step_keys() {
        let s = scalar(r#"[[0, 0, "ease"], [10, 10, "step"], [20, 0], [30, 10]]"#);
        assert!((s.at(5.0) - 5.0).abs() < 1e-5, "eased halfway is halfway");
        assert!((s.at(2.5) - 1.5625).abs() < 1e-5, "and slow out of the key");
        assert_eq!(s.at(19.0), 10.0, "a step holds until the next key");
        assert_eq!(s.at(25.0), 5.0, "a key without an ease is linear");
        // A key's own ease wins over the list's.
        let s = scalar(r#"{"ease": "step", "keys": [[0, 0, "linear"], [10, 10], [20, 0]]}"#);
        assert_eq!(s.at(5.0), 5.0);
        assert_eq!(s.at(15.0), 10.0);
        assert!(serde_json::from_str::<Scalar>(r#"[[0, 0, "bouncy"], [1, 1]]"#).is_err(), "an unknown ease is an error");
    }
}

#[cfg(test)]
mod background_tests {
    use super::Shot;

    fn note(extra: &str) -> Option<String> {
        let text = format!(r#"{{"width": 8, "height": 8, "fps": 24, "frames": [1, 1], "models": [], "cameras": []{extra}}}"#);
        serde_json::from_str::<Shot>(&text).expect("shot parses").background_note()
    }

    #[test]
    fn a_background_the_world_covers_is_named() {
        let seen = note(r#", "background": [1, 0, 0], "world": {"color": [0, 0, 1]}"#).expect("a warning");
        assert!(seen.contains("world.color") && seen.contains("world.ambient"), "{seen}");
        assert!(note(r#", "background": [1, 0, 0], "world": {"image": "sky.png"}"#).unwrap().contains("world.image"));
    }

    #[test]
    fn a_background_that_shows_says_nothing() {
        assert_eq!(note(r#", "background": [1, 0, 0]"#), None);
        assert_eq!(note(r#", "background": [1, 0, 0], "world": {"ambient": [0.1, 0.1, 0.1]}"#), None);
        assert_eq!(note(r#", "background": [1, 0, 0], "world": {"color": [1, 0, 0]}"#), None);
        assert_eq!(note(r#", "world": {"color": [0, 0, 1]}"#), None);
    }
}
