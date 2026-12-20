//! The native section exists only for live COM objects. GPU handles are
//! never persisted. Guest heap addresses remain owned by the kernel archive.
use super::*;
use pocket_kernel::KernelState;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(with = "serde_bytes")]
    objects: Vec<u8>,
    graphics: Option<pocket_d3dm::GraphicsSnapshot>,
}
pub fn capture() -> std::result::Result<Option<Snapshot>, String> {
    SESSION.with_borrow_mut(|s| {
        s.capture_targets()?;
        if s.objects.is_empty() {
            return Ok(None);
        }
        let graphics = s
            .display
            .as_ref()
            .map(|d| d.device.capture_graphics())
            .transpose()?;
        let mut objects = Vec::new();
        pocket_snapshot::write_value(&mut objects, s).map_err(|e| e.to_string())?;
        pocket_snapshot::write_value(&mut objects, &s.extra).map_err(|e| e.to_string())?;
        pocket_snapshot::write_value(&mut objects, &(&s.targets.samples, s.targets.viewport))
            .map_err(|e| e.to_string())?;
        pocket_snapshot::write_value(&mut objects, &s.targets.formats)
            .map_err(|e| e.to_string())?;
        if let Some(d) = &s.display {
            pocket_snapshot::write_value(&mut objects, &d.device.max_mip)
                .map_err(|e| e.to_string())?;
        }
        Ok(Some(Snapshot { objects, graphics }))
    })
}
pub fn restore_snapshot(
    saved: Option<Snapshot>,
    kernel: &KernelState,
) -> std::result::Result<(), String> {
    let Some(saved) = saved else {
        take();
        return Ok(());
    };
    let mut input = saved.objects.as_slice();
    let mut session: Session = pocket_snapshot::read_value(&mut input, saved.objects.len() as u64)
        .map_err(|e| e.to_string())?;
    if !input.is_empty() {
        let len = input.len();
        session.extra =
            pocket_snapshot::read_value(&mut input, len as u64).map_err(|e| e.to_string())?;
    }
    if !input.is_empty() {
        let len = input.len();
        (session.targets.samples, session.targets.viewport) =
            pocket_snapshot::read_value(&mut input, len as u64).map_err(|e| e.to_string())?;
    }
    if !input.is_empty() {
        let len = input.len();
        session.targets.formats =
            pocket_snapshot::read_value(&mut input, len as u64).map_err(|e| e.to_string())?;
        if session.targets.formats.get(&0).is_some_and(|&fmt| {
            session
                .display
                .as_ref()
                .is_none_or(|d| d.auto_format != fmt)
        }) {
            return Err("invalid automatic depth format".into());
        }
    }
    if !input.is_empty() {
        let len = input.len();
        session
            .display
            .as_mut()
            .ok_or("missing device")?
            .device
            .max_mip =
            pocket_snapshot::read_value(&mut input, len as u64).map_err(|e| e.to_string())?;
    }
    if !input.is_empty()
        || !session
            .targets
            .samples
            .valid(&session.targets, session.display.as_ref())
        || session.targets.viewport.is_some_and(|v| {
            session
                .display
                .as_ref()
                .is_none_or(|d| !session.targets.valid_viewport(&d.device, v))
        })
        || !session.extra.valid(&session)
        || session.objects.is_empty()
        || session.objects.len() > 1024
        || !session.targets.valid()
    {
        return Err("invalid native D3DM snapshot".into());
    }
    match (session.display.as_mut(), saved.graphics) {
        (Some(d), Some(graphics)) => d.device.restore_graphics(graphics)?,
        (None, None) if session.objects.values().all(|o| o.kind == Kind::Factory) => {}
        _ => return Err("missing native D3DM device state".into()),
    }
    session
        .validate(kernel)
        .map_err(|hr| format!("invalid D3DM resources or unavailable renderer ({hr:#x?})"))?;
    restore(session);
    Ok(())
}
impl Session {
    fn validate(&mut self, k: &KernelState) -> Result<()> {
        let mut total = 0u64;
        let mut names = std::collections::HashSet::new();
        let kind = |id: u32| self.objects.get(&id).map(|o| o.kind);
        for (&id, o) in &self.objects {
            let head = (o.kind.methods().len() as u32 + 1) * 4;
            let len = match o.kind {
                Kind::Device => {
                    require(self.display.as_ref().is_some_and(|d| d.id == id))?;
                    0
                }
                Kind::Factory => 0,
                Kind::SwapChain => {
                    require(self.extra.chains.contains_key(&id))?;
                    0
                }
                Kind::Surface => {
                    require(self.surfaces.contains_key(&id) || self.targets.contains(id))?;
                    0
                }
                _ => self.resources.get_mut(&id).ok_or(INVALID)?.restore(
                    &mut self.display.as_mut().ok_or(INVALID)?.device,
                    id,
                    o.kind,
                )?,
            };
            require(id != 0 && id.is_multiple_of(4) && k.heap.msize(id) == Some(head + len))?;
            if let Some(texture) = self.resources.get(&id).and_then(|r| r.texture.as_ref()) {
                require(names.insert(texture.context_name()))?;
            }
            total += u64::from(len);
        }
        require(
            total <= 32 << 20
                && self.resources.keys().all(|id| {
                    matches!(kind(*id), Some(Kind::Texture | Kind::Vertex | Kind::Index))
                }),
        )?;
        self.texture_budget()?;
        let mut levels = std::collections::HashSet::new();
        for (&id, &(owner, level)) in &self.surfaces {
            require(levels.insert((owner, level)) && self.targets.samples.count(id) == 0)?;
            if let Some(color) = self.targets.colors.get_mut(&id) {
                let r = self.resources.get(&owner).ok_or(INVALID)?;
                let (w, h, _, _) = r.level(level)?;
                require(
                    r.usage & 1 != 0
                        && r.format == color.format
                        && (w, h) == (color.target.width, color.target.height),
                )?;
                color.texture = Some((r.texture.as_ref().ok_or(INVALID)?.context_name(), level));
            }
            require(
                kind(id) == Some(Kind::Surface)
                    && kind(owner) == Some(Kind::Texture)
                    && self.resources.get(&owner).is_some_and(|r| level < r.levels),
            )?;
        }
        let t = &self.targets;
        require(
            (t.back == 0 || t.back != t.auto)
                && [t.auto, t.back].iter().all(|id| {
                    !self.surfaces.contains_key(id)
                        && !t.colors.contains_key(id)
                        && !t.depths.contains_key(id)
                })
                && t.depths
                    .keys()
                    .all(|id| !self.surfaces.contains_key(id) && !t.colors.contains_key(id)),
        )?;
        for id in t
            .colors
            .keys()
            .chain(t.depths.keys())
            .copied()
            .chain([t.auto, t.back].into_iter().filter(|x| *x != 0))
        {
            require(kind(id) == Some(Kind::Surface))?;
        }
        if let Some(d) = self.display.as_mut() {
            require(
                kind(d.id) == Some(Kind::Device)
                    && kind(d.factory) == Some(Kind::Factory)
                    && d.states.len() == 50
                    && (1..=8).contains(&d.states[26])
                    && d.device.size() == (k.framebuffer.width, k.framebuffer.height),
            )?;
            require(
                (d.stream == 0 || kind(d.stream) == Some(Kind::Vertex))
                    && (d.indices == 0 || kind(d.indices) == Some(Kind::Index)),
            )?;
            for (stage, &id) in d.textures.iter().enumerate() {
                if id != 0 {
                    let texture = self
                        .resources
                        .get(&id)
                        .and_then(|r| r.texture.as_ref())
                        .ok_or(INVALID)?;
                    d.device
                        .bind_texture(stage, Some(texture))
                        .map_err(status)?;
                }
            }
        }
        Ok(())
    }
}

#[test]
fn legacy_native_archive_has_no_extension() {
    use super::tests::{call, fixture};
    fixture(false, |c, f, d| {
        let mut saved = capture().unwrap().unwrap();
        saved.objects.clear();
        SESSION.with_borrow(|s| pocket_snapshot::write_value(&mut saved.objects, s).unwrap());
        take();
        restore_snapshot(Some(saved), c.kernel).unwrap();
        call(c, d, "GetCurrentTexturePalette", &[0x1100]).unwrap();
        assert_eq!(read(c, 0x1100), Ok([0]));
        for id in [d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}

#[test]
fn rejected_surface_alias_preserves_the_live_session() {
    use super::tests::{call, fixture};
    fixture(false, |c, f, d| {
        call(c, d, "GetBackBuffer", &[0, 0, 0x1100]).unwrap();
        let [back] = read(c, 0x1100).unwrap();
        let mut saved = capture().unwrap().unwrap();
        // A single COM address cannot own both implicit attachments.
        SESSION.with_borrow_mut(|s| {
            s.targets.auto = back;
            saved.objects.clear();
            pocket_snapshot::write_value(&mut saved.objects, s).unwrap();
            s.targets.auto = 0;
        });
        assert!(restore_snapshot(Some(saved), c.kernel).is_err());
        call(c, d, "GetRenderTarget", &[0x1100]).unwrap();
        assert_eq!(read(c, 0x1100), Ok([back]));
        for id in [back, back, d, f] {
            call(c, id, "Release", &[]).unwrap();
        }
    })
}
