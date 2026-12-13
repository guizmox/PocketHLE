//! Guest-local document navigation. Pixels and hit targets are rebuilt from
//! the mounted filesystem after a restore, never serialized as guest memory.
use crate::Framebuffer;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Navigation {
    pub owner: (usize, u32, u32),
    pub path: String,
    pub scroll: i32,
    pub history: Vec<(String, i32)>,
}

pub struct Document {
    pub navigation: Navigation,
    pub view: Option<View>,
}

pub struct View {
    pub frame: Framebuffer,
    pub links: Vec<([i32; 4], String)>,
    pub max_scroll: i32,
}
