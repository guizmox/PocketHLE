//! Optional native state, appended separately to preserve earlier COM archives.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Extra {
    pub copy_swap: BTreeSet<u32>,
    pub chains: BTreeMap<u32, u32>,
    pub images: BTreeSet<u32>,
    pub clean: BTreeSet<u32>,
    pub clip: [u32; 2],
    palettes: BTreeMap<u32, Vec<u32>>,
    current: u32,
}
impl Extra {
    pub fn palette(&self) -> Option<&[u32]> {
        self.palettes.get(&self.current).map(Vec::as_slice)
    }
    pub fn swap_effect(&mut self, id: u32, effect: u32) {
        if matches!(effect, 3 | 4) {
            self.copy_swap.insert(id);
        } else {
            self.copy_swap.remove(&id);
        }
    }
    pub fn reset(&mut self) {
        self.clip = [0; 2];
    }
    pub fn valid(&self, s: &Session) -> bool {
        self.current < 256
            && self.copy_swap.iter().all(|id| {
                self.chains.contains_key(id) || s.display.as_ref().is_some_and(|d| *id == d.id)
            })
            && self
                .palettes
                .iter()
                .all(|(&i, p)| i < 256 && p.len() == 256)
            && self.clip.iter().all(|x| *x <= 63)
            && self.chains.iter().all(|(chain, back)| {
                s.objects
                    .get(chain)
                    .is_some_and(|o| o.kind == Kind::SwapChain && o.refs != 0)
                    && s.objects.get(back).is_some_and(|o| o.refs != 0)
                    && !s.surfaces.contains_key(back)
                    && s.targets.colors.get(back).is_some_and(|rt| {
                        rt.format == 4
                            && s.display.as_ref().is_some_and(|d| {
                                d.device.size() == (rt.target.width, rt.target.height)
                            })
                    })
            })
            && self.chains.values().collect::<BTreeSet<_>>().len() == self.chains.len()
            && self.images.iter().chain(&self.clean).all(|id| {
                s.resources
                    .get(id)
                    .is_some_and(|r| r.ty == 3 && r.pool == 1)
            })
    }
}
impl Session {
    pub(super) fn extra_call(&mut self, c: &mut CallCtx, name: &str, a: [u32; 8]) -> Result<u32> {
        let e = &mut self.extra;
        match name {
            "SetClipStatus" => {
                let v = read::<2>(c, a[0])?;
                require(v[0] | v[1] <= 63)?;
                e.clip = v;
            }
            "GetClipStatus" => write(c, a[0], &e.clip)?,
            "GetCurrentTexturePalette" => write(c, a[0], &[e.current])?,
            "GetPaletteEntries" => {
                let entries = e.palettes.get(&a[0]).ok_or(INVALID)?;
                require(a[1] != 0 && a[1].checked_add(1024).is_some())?;
                c.cpu
                    .check_guest_access(a[1], 1024, pocket_cpu::Prot::WRITE)
                    .map_err(|_| INVALID)?;
                for (i, chunk) in entries.chunks(64).enumerate() {
                    write(c, a[1] + i as u32 * 256, chunk)?
                }
            }
            "SetPaletteEntries" | "SetCurrentTexturePalette" => {
                require(a[0] < 256)?;
                let set = name == "SetPaletteEntries";
                let replacement = if set {
                    Some(read::<256>(c, a[1])?.to_vec())
                } else {
                    None
                };
                if !set {
                    require(e.palettes.contains_key(&a[0]))?;
                }
                if !set || a[0] == e.current {
                    require(self.resources.values().all(|r| r.format != 12 || !r.locked))?;
                    let d = self.display.as_mut().ok_or(INVALID)?;
                    let palette = replacement
                        .as_deref()
                        .or_else(|| e.palettes.get(&a[0]).map(Vec::as_slice));
                    for r in self
                        .resources
                        .values_mut()
                        .filter(|r| pocket_d3dm::format::indexed(r.format) && r.texture.is_some())
                    {
                        r.refresh(c, d, palette)?;
                    }
                    e.current = a[0];
                }
                if let Some(entries) = replacement {
                    e.palettes.insert(a[0], entries);
                }
            }
            _ => return Err(UNAVAILABLE),
        }
        Ok(0)
    }
}
