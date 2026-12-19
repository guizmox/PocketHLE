//! Checkpoints are taken between callbacks. GL names and host pointers never
//! cross sessions. Rebuild reservations after validating guest object IDs.
use super::*;
use crate::vm::{MachineSnapshot, ObjectGraph};
use std::collections::BTreeSet;

impl Graphics {
    fn busy(&self) -> bool {
        self.buffers.values().any(vertex::Buffer::busy)
            || self.display.as_ref().is_some_and(|d| {
                d.passes.busy()
                    || d.device.overlay_active()
                    || d.sprites.active.is_some()
                    || d.uploads.busy()
                    || d.meshes.busy()
            })
    }
    pub(crate) fn checkpoint(&self) -> Result<Option<Vec<u8>>, String> {
        if !self.active() {
            return Ok(None);
        }
        if self.busy() {
            return Err("Finish managed D3DM locks and present pending multisample or text passes before saving".into());
        }
        let gpu = self
            .display
            .as_ref()
            .map(|d| d.device.capture_graphics())
            .transpose()?;
        let mut bytes = Vec::new();
        pocket_snapshot::write_value(&mut bytes, &(self, gpu)).map_err(|e| e.to_string())?;
        if let Some(d) = &self.display {
            pocket_snapshot::write_value(
                &mut bytes,
                &(
                    d.device.max_mip,
                    d.stencil,
                    d.stencil_mask,
                    &d.wide,
                    d.passes.count(),
                    &d.passes.surfaces,
                    &d.palette,
                ),
            )
            .map_err(|e| e.to_string())?;
        }
        if !self.samples.is_empty() {
            pocket_snapshot::write_value(&mut bytes, &self.samples).map_err(|e| e.to_string())?;
        }
        Ok(Some(bytes))
    }
    pub(crate) fn restore_checkpoint(
        bytes: Option<Vec<u8>>,
        machine: &MachineSnapshot,
    ) -> Result<Self, String> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let mut input = bytes.as_slice();
        let (mut state, gpu): (Self, Option<pocket_d3dm::GraphicsSnapshot>) =
            pocket_snapshot::read_value(&mut input, bytes.len() as u64)
                .map_err(|e| e.to_string())?;
        let mut count = 0u32;
        let mut surfaces = surfaces::Surfaces::default();
        if let Some(d) = state.display.as_mut() {
            if input.is_empty() {
                d.stencil = DEFAULT_STENCIL;
            } else {
                let len = input.len();
                (
                    d.device.max_mip,
                    d.stencil,
                    d.stencil_mask,
                    d.wide,
                    count,
                    surfaces,
                    d.palette,
                ) = pocket_snapshot::read_value(&mut input, len as u64)
                    .map_err(|e| e.to_string())?;
                if !matches!(d.stencil_mask, 0 | 1 | 15 | 255)
                    || d.wide.iter().any(|(id, v)| {
                        d.index_buffers
                            .get(id)
                            .is_none_or(|b| !b.valid_wide(v.len()))
                    })
                {
                    return Err("Invalid managed D3DM extension".into());
                }
            }
        }
        if !input.is_empty() {
            let len = input.len();
            state.samples =
                pocket_snapshot::read_value(&mut input, len as u64).map_err(|e| e.to_string())?;
            if state
                .samples
                .iter()
                .any(|(id, n)| !state.parameters.contains_key(id) || !matches!(n, 0 | 2 | 4))
            {
                return Err("Invalid sample configuration".into());
            }
        }
        let live = |id| machine.live_object(id);
        if !input.is_empty()
            || state.busy()
            || state
                .parameters
                .keys()
                .chain(state.materials.keys())
                .chain(state.matrices.keys())
                .chain(state.buffers.keys())
                .any(|&id| !live(id))
        {
            return Err("Invalid managed D3DM resource".into());
        }
        match (&mut state.display, gpu) {
            (None, None) if state.buffers.is_empty() => {}
            (Some(d), Some(saved)) => {
                d.device.restore_graphics(saved)?;
                d.passes = passes::Passes::new(
                    d.device.size(),
                    count,
                    d.device.has_depth_surface(),
                    d.stencil_mask,
                )
                .map_err(|_| "Invalid sample planes")?;
                if surfaces.active() {
                    surfaces.set_test(d.stencil)
                } else {
                    d.device.apply_stencil(d.stencil, d.stencil_mask)
                }
                .map_err(|_| "Invalid stencil state")?;
                d.passes.surfaces = surfaces;
                d.restore_resources(&mut state.buffers, live).map_err(|e| {
                    format!("Invalid managed D3DM resources or unavailable renderer ({e:?})")
                })?;
                let d = state.display.as_ref().ok_or("Missing D3DM device")?;
                let mut roots = Vec::new();
                for id in std::iter::once(d.id)
                    .chain(state.buffers.keys().copied())
                    .chain(d.index_buffers.keys().copied())
                {
                    state.trace(id, &mut roots);
                }
                if !roots.into_iter().all(|v| machine.validate_value(v)) {
                    return Err("Invalid managed D3DM reference".into());
                }
            }
            _ => return Err("Missing managed D3DM device".into()),
        }
        Ok(state)
    }
}
impl Display {
    fn restore_resources(
        &mut self,
        buffers: &mut BTreeMap<usize, vertex::Buffer>,
        live: impl Fn(usize) -> bool + Copy,
    ) -> Result<(), Error> {
        if !live(self.id)
            || self.textures.len() > MAX_TEXTURES
            || buffers.len() > 256
            || self.index_buffers.len() > 256
            || self
                .index_buffers
                .keys()
                .chain(self.sprites.ids.iter())
                .chain(self.fonts.keys())
                .chain(self.textures.keys())
                .any(|&id| !live(id))
            || self
                .indices
                .is_some_and(|id| !self.index_buffers.contains_key(&id))
            || self
                .stream
                .is_some_and(|id| !buffers.contains_key(&id) && !self.uploads.contains(id))
        {
            return Err(Error::InvalidCall);
        }
        self.overlay = None;
        let mut names = BTreeSet::new();
        let mut remaining = TEXTURE_BYTES;
        for (&id, t) in &mut self.textures {
            self.device.restore_texture(t, self.uploads.layout(id))?;
            if !names.insert(t.context_name()) {
                return Err(Error::InvalidCall);
            }
            remaining = remaining.checked_sub(t.bytes()).ok_or(Error::WorkLimit)?;
        }
        self.passes
            .surfaces
            .validate(&self.textures, &self.bound, &self.uploads, live)?;
        self.meshes.restore(live)?;
        self.uploads.restore(&mut self.device, live)?;
        self.palette.validate(&self.uploads, &self.textures)?;
        let mut vertices = 4 * pocket_d3dm::MAX_VERTICES;
        for b in buffers.values_mut() {
            b.restore(&mut self.device, &mut vertices)?;
        }
        let mut indices = 1_048_576;
        for b in self.index_buffers.values_mut() {
            b.restore(&mut self.device, &mut indices)?;
        }
        for (stage, id) in self.bound.into_iter().enumerate() {
            self.set_texture(stage, id)
                .map_err(|_| Error::InvalidCall)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_device_rebinds_textures_and_preserves_pixels() {
        roundtrip(false)
    }
    #[test]
    #[ignore = "requires host OpenGL"]
    fn managed_gpu_checkpoint() {
        roundtrip(true)
    }
    fn roundtrip(gpu: bool) {
        let mut machine = Machine::new(100);
        let id = machine.service_identity().unwrap();
        let control = machine.service_identity().unwrap();
        let texture = machine.service_identity().unwrap();
        let mut d = Display::new(
            &mut machine,
            id,
            control,
            Device::new((16, 16), gpu, 1).unwrap(),
        )
        .unwrap();
        assert_eq!(d.device.gpu_active(), gpu);
        d.device.clear_target(0xff00ff00).unwrap();
        d.textures
            .insert(texture, d.device.upload_rgba(2, 2, vec![255; 16]).unwrap());
        d.set_texture(0, Some(texture)).unwrap();
        let mut state = Graphics {
            display: Some(Box::new(d)),
            ..Default::default()
        };
        let snapshot = machine.checkpoint().unwrap();
        let bytes = state.checkpoint().unwrap();
        state.display.as_mut().unwrap().sprites.active = Some(id);
        assert!(state.checkpoint().is_err());
        drop(state);
        let mut resumed = Graphics::restore_checkpoint(bytes, &snapshot).unwrap();
        let d = resumed.display.as_mut().unwrap();
        assert_eq!(d.bound[0], Some(texture));
        d.device.present().unwrap();
        assert_eq!(&d.device.frame().unwrap().2[..2], &0x07e0_u16.to_le_bytes());
        let mut pixels = [0; 16];
        d.device
            .read_level(&d.textures[&texture], 0, &mut pixels)
            .unwrap();
        assert_eq!(pixels, [255; 16]);
        assert!(Graphics::restore_checkpoint(Some(vec![0; 5]), &snapshot).is_err());
    }
}
