//! Clean-room OpenGL ES 1.x / EGL 1.0 implementation for PocketHLE.
//!
//! This crate provides the entry points that `libGLES_CM.dll` and
//! `libGLES_CL.dll` export. Windows Mobile games link these libraries
//! by ordinal only, so the ordinal tables in `data/` are the ABI
//! contract — the names exist for human debugging, not for the guest.
//!
//! A new context starts in software. Frontends normally enable host GL for
//! GLES 1.x and managed Direct3D Mobile. They share vertex processing,
//! lighting, texture stages and rasterization. Native EGL can publish shared
//! textures. Managed clients resolve to RGB565 for Windows Forms.

#![allow(clippy::chunks_exact_to_as_chunks)]

pub mod combiner_program;
pub mod consts;
pub mod context;
pub mod fixed;
pub mod gpu;
pub mod lighting;
pub mod matrix;
pub mod multisample;
pub mod ordinals;
pub mod raster;
mod renderer_info;
pub use renderer_info::{Acceleration, RendererInfo};
pub mod texture;

pub use consts::*;
pub use fixed::{to_f32 as fixed_to_f32, word_to_f32, word_to_f32_bits};
pub use matrix::{Matrix4, MatrixMode, MatrixStack, IDENTITY};
pub use ordinals::{entry_count, is_gles_dll, lookup, names_for};
pub use texture::Texture;
