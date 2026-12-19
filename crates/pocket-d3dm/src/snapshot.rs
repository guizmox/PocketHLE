//! Context snapshots carry decoded textures and authoritative host attachments.
//! Native geometry reservations are rebuilt from checked CPU mirrors.
use super::*;
use pocket_gles::context::{ContextSnapshot, SurfaceSnapshot};
#[derive(serde::Serialize, serde::Deserialize)]
pub struct GraphicsSnapshot {
    state: ContextSnapshot,
    surface: SurfaceSnapshot,
    stencil: Option<pocket_gles::raster::Stencil>,
}
pub(super) fn empty() -> Context {
    Context::new_rgb565(1, 1)
}
impl Device {
    pub fn capture_graphics(&self) -> Result<GraphicsSnapshot, String> {
        Ok(GraphicsSnapshot {
            state: self.context.capture_state(&mut None)?,
            surface: self.context.capture_surface()?,
            stencil: self.context.target.stencil.clone(),
        })
    }
    pub fn restore_graphics(&mut self, s: GraphicsSnapshot) -> Result<(), String> {
        let (w, h) = self.size;
        if !(1..=2048).contains(&w)
            || !(1..=2048).contains(&h)
            || self.overlay
            || self.stages.iter().any(|t| t.coordinate >= MAX_STAGES)
        {
            return Err("invalid saved D3DM device".into());
        }
        let mut context = s.state.restore()?;
        let mut surface = s.surface.restore(context.render_resolution_policy())?;
        if (surface.target.width, surface.target.height) != self.size
            || s.stencil
                .as_ref()
                .is_some_and(|v| v.pixels.len() != (w * h) as usize)
        {
            return Err("invalid saved D3DM surface".into());
        }
        surface.target.stencil = s.stencil;
        context.park_surface(&mut surface);
        self.context = context;
        self.bound = [0; MAX_STAGES];
        self.frame = vec![0; (w * h * 2) as usize];
        self.generation = 0;
        Ok(())
    }
    pub fn restore_texture(
        &self,
        t: &mut Texture,
        layout: Option<((u32, u32), u32)>,
    ) -> Result<(), Error> {
        let image = self
            .context
            .textures
            .get(&t.name)
            .ok_or(Error::InvalidCall)?;
        if t.bytes() != Texture::storage_bytes(image.width, image.height)?
            || layout.is_some_and(|(size, levels)| {
                (image.width, image.height) != size
                    || image.base_level >= levels
                    || image.max_level.checked_add(1) != Some(levels)
            })
        {
            return Err(Error::InvalidCall);
        }
        t.owner = self.texture_owner.clone();
        Ok(())
    }
}
