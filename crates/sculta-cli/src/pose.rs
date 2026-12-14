//! `--pose` / `--rig` / `--time` / `--frames` / `--cols`: render a rigged scene in a pose or clip frame.

use sculta_core::render::Camera;
use sculta_core::rig::{render_posed_png, Pose, PoseRequest, Rig};
use sculta_core::{Scene, SceneError};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct PoseOptions {
    pub rig: Option<PathBuf>,
    /// Pose names, clip names or pose files. A cell is made for each pose and time.
    pub poses: Vec<String>,
    pub times: Vec<f64>,
    /// Sample this many evenly spaced times from the start of the clip to its end.
    pub frames: Option<usize>,
    pub cols: Option<usize>,
}

impl PoseOptions {
    pub fn is_set(&self) -> bool {
        !self.poses.is_empty()
            || self.rig.is_some()
            || !self.times.is_empty()
            || self.frames.is_some()
            || self.cols.is_some()
    }
}

fn err(msg: impl Into<String>) -> SceneError {
    SceneError::OpFailed(msg.into())
}

/// A pose file is `{"Bone": [rx, ry, rz], ...}`; `{"pose": {...}}` is accepted as well.
fn read_pose_file(path: &Path, rig: &Rig) -> Result<Pose, SceneError> {
    let text = fs::read_to_string(path).map_err(|e| err(format!("read {}: {e}", path.display())))?;
    let mut value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| err(format!("pose file {}: {e}", path.display())))?;
    if let Some(inner) = value.get("pose").filter(|v| v.is_object()).cloned() {
        value = inner;
    }
    let map: std::collections::BTreeMap<String, Vec<f64>> = serde_json::from_value(value)
        .map_err(|e| err(format!("pose file {}: expected {{\"Bone\": [rx, ry, rz]}}: {e}", path.display())))?;
    let mut pose = Pose::new();
    for (bone, v) in map {
        if rig.bone(&bone).is_none() {
            return Err(err(format!("pose file {}: unknown bone '{bone}'", path.display())));
        }
        if v.len() != 3 && v.len() != 6 {
            return Err(err(format!("pose file {}: bone '{bone}' needs 3 or 6 numbers", path.display())));
        }
        let mut a = [0.0; 6];
        a[..v.len()].copy_from_slice(&v);
        pose.insert(bone, a);
    }
    Ok(pose)
}

fn load_rig(scene: &Scene, opts: &PoseOptions) -> Result<Rig, SceneError> {
    let Some(path) = &opts.rig else {
        return Ok((*scene.rig).clone());
    };
    let text = fs::read_to_string(path).map_err(|e| err(format!("read {}: {e}", path.display())))?;
    Rig::from_json(&text).map_err(err)
}

/// Write the skinned `.glb` and its spring-bone sidecar. Returns notes for the caller to print.
pub fn export_rigged(scene: &Scene, opts: &PoseOptions, glb: &Path) -> Result<Vec<String>, SceneError> {
    scene.export_rigged_glb_path(&load_rig(scene, opts)?, glb)
}

/// Render the posed scene. Returns a line per note for the caller to print.
pub fn render(
    scene: &Scene,
    opts: &PoseOptions,
    png: &Path,
    size: usize,
    view: &str,
    camera: Option<&Path>,
) -> Result<Vec<String>, SceneError> {
    let mut rig = load_rig(scene, opts)?;
    // A pose file joins the rig's poses under the name it was given.
    for spec in &opts.poses {
        let known = spec == "rest" || rig.poses.contains_key(spec) || rig.anims.contains_key(spec);
        if !known && Path::new(spec).is_file() {
            let pose = read_pose_file(Path::new(spec), &rig)?;
            rig.poses.insert(spec.clone(), pose.into_iter().map(|(b, v)| (b, v.to_vec())).collect());
        }
    }
    let cam: Option<Camera> = camera
        .map(|path| {
            serde_json::from_slice(&fs::read(path).map_err(|e| err(format!("read {}: {e}", path.display())))?)
                .map_err(|e| err(format!("camera {}: {e}", path.display())))
        })
        .transpose()?;
    let req = PoseRequest {
        poses: opts.poses.clone(),
        times: opts.times.clone(),
        frames: opts.frames,
        cols: opts.cols,
    };
    let (bytes, notes) = render_posed_png(scene, &rig, &req, size, view, cam.as_ref()).map_err(err)?;
    fs::write(png, bytes).map_err(|e| err(format!("write {}: {e}", png.display())))?;
    Ok(notes)
}
