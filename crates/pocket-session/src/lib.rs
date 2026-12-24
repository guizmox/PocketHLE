//! Frontend-neutral session services. UI, JNI and presentation stay in frontends.
mod control;
pub use control::{Control, SessionFailure};

#[derive(Clone)]
pub struct LaunchContext {
    pub library: std::path::PathBuf,
    pub game: pocket_library::GameEntry,
    pub card: std::path::PathBuf,
    pub config: pocket_library::LauncherConfig,
}
pub mod compatibility;
pub mod input;
pub mod launch;
pub mod pacing;
pub mod presentation;
#[cfg(feature = "snapshots")]
pub mod snapshot;

pub mod visual;

pub mod ce;
pub mod devices;
pub mod essentials;
pub mod gizmondo_profile;
pub mod graphics_pack;
pub mod shader_archive;
pub mod texture_pack;
