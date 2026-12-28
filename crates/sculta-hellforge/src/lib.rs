//! HellForge export: rigid and bending parts on the exact joints of an existing skeleton, with clips.
//!
//! The ordinary rigged export builds joints from `bone(...)`, so a joint has a place but no turn or
//! scale of its own. Game animations need the joints as they are. Here they come from a file, and
//! the script only says which part follows which joints. A creature of its own needs no file: its
//! bones become the joints.
//!
//! See `docs/hellforge.md`.

mod atlas;
mod bake;
mod check;
mod clips;
mod copies;
mod export;
mod glb;
mod hidden;
mod math;
mod noise;
mod skeleton;
mod tree;
mod wear;

pub use bake::{Panels, TextureReport, Textures, ZoneMap, ZoneReport, ZoneUse};
pub use hidden::Hidden;
pub use check::{check, BackFace, BackFaces, Checks, Flicker, Loose};
pub use export::{export, AtlasReport, ClipReport, Export, MeshReport, Moved, Options, Report};
pub use skeleton::{Axes, Joint, Skeleton};
