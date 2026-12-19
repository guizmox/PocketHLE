//! A texture level and its surface share guest pixels and a single lock.
//! Retaining a surface retains its container, never the other way round.
use super::*;

impl Session {
    pub(in crate::d3dm) fn surface(
        &mut self,
        c: &mut CallCtx,
        owner: u32,
        level: u32,
        out: u32,
    ) -> Result<u32> {
        write(c, out, &[0])?;
        self.resources.get(&owner).ok_or(INVALID)?.level(level)?;
        if let Some((&id, _)) = self
            .surfaces
            .iter()
            .find(|(_, parent)| **parent == (owner, level))
        {
            return self.return_ref(c, out, id);
        }
        self.add_ref(owner)?;
        match self.publish(c, Kind::Surface, 0, out) {
            Ok(id) => {
                self.surfaces.insert(id, (owner, level));
                Ok(0)
            }
            Err(hr) => {
                self.release(c, owner);
                Err(hr)
            }
        }
    }
    pub(in crate::d3dm) fn surface_call(
        &mut self,
        c: &mut CallCtx,
        id: u32,
        name: &str,
        a: [u32; 8],
    ) -> Result<u32> {
        let (owner, level) = *self.surfaces.get(&id).ok_or(INVALID)?;
        let mut level_args = [0; 8];
        level_args[0] = level;
        level_args[1..4].copy_from_slice(&a[..3]);
        match name {
            "GetContainer" if self.extra.images.contains(&owner) => {
                write(c, a[1], &[0])?;
                Err(0x80004002)
            }
            "GetContainer" => self.call(c, owner, "QueryInterface", a),
            "GetDesc" => self.resource_call(c, owner, "GetLevelDesc", level_args),
            "LockRect" | "UnlockRect" => self.resource_call(c, owner, name, level_args),
            "GetDC" => {
                self.resources
                    .get_mut(&owner)
                    .ok_or(INVALID)?
                    .open_dc(c, a[0], level)?;
                Ok(0)
            }
            "ReleaseDC" => {
                let r = self.resources.get_mut(&owner).ok_or(INVALID)?;
                let (dc, bitmap) = r.dc.ok_or(INVALID)?;
                require(dc == a[0] && r.locked_level == level)?;
                let result = crate::coredll::sync_bitmap_to_guest(c, bitmap);
                r.close_dc(c);
                result.map_err(|_| INVALID)?;
                self.extra.clean.remove(&owner);
                if !self.extra.images.contains(&owner) {
                    r.upload(c, self.display.as_mut().ok_or(INVALID)?, None)?;
                }
                Ok(0)
            }
            _ => self.resource_call(c, owner, name, a),
        }
    }
}
impl Resource {
    fn open_dc(&mut self, c: &mut CallCtx, out: u32, level: u32) -> Result<()> {
        write(c, out, &[0])?;
        require(!self.locked)?;
        if self.format != 4 || self.usage & 0x10 == 0 {
            return Err(UNAVAILABLE);
        }
        let (w, h, offset, _) = self.level(level)?;
        let bitmap = c
            .kernel
            .gdi
            .register_dib(pocket_kernel::gdi::Bitmap::new_dib(
                w,
                h,
                16,
                self.data + offset,
                w * self.stride,
                false,
                Vec::new(),
                false,
            ));
        let dc = c.kernel.gdi.create_memory_dc();
        c.kernel.gdi.select_into(dc, bitmap);
        self.dc = Some((dc, bitmap));
        self.locked_level = level;
        self.locked = true;
        if crate::coredll::sync_dib_from_guest(c, dc).is_err() || write(c, out, &[dc]).is_err() {
            self.close_dc(c);
            return Err(INVALID);
        }
        Ok(())
    }
    pub(in crate::d3dm) fn close_dc(&mut self, c: &mut CallCtx) {
        if let Some((dc, bitmap)) = self.dc.take() {
            c.kernel.gdi.delete(dc);
            c.kernel.gdi.delete(bitmap);
            self.locked = false;
        }
    }
}
