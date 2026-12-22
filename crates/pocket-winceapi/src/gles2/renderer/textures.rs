//! Optional static 2D textures. Guest storage, queries and snapshots always see the original.
use super::*;
use crate::gles::MATERIAL_PREVIEW_SIDE;
use pocket_gles::gpu::pack::{self, Sample, TextureKey};
use pocket_gles::{
    GL_ATC_RGBA_EXPLICIT_ALPHA_AMD, GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD, GL_ATC_RGB_AMD,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Textures {
    capture: bool,
    recording: Option<pack::CaptureSink>,
    preview: Option<Preview>,
    targets: HashSet<u32>,
    // One guest texture may already be bound to several units when its base changes.
    units: Vec<u32>,
    originals: HashMap<u32, (TextureKey, std::sync::Arc<[u8]>)>,
    captured: usize,
    replacements: HashMap<u32, Replacement>,
    allocated: usize,
    // Only units currently using a replaced texture. No scan of all units per draw.
    bound: Vec<(u32, u32, u32)>,
}
enum Preview {
    Highlight(Instant),
    Tune(Box<Tuning>),
}

struct Tuning {
    key: TextureKey,
    source: pocket_gles::Texture,
    updates: std::sync::mpsc::Receiver<Option<pack::Rule>>,
    applied: Option<pack::Rule>,
    pending: Option<pack::Rule>,
    next: Instant,
}

const INTERVAL: Duration = Duration::from_nanos(66_666_667);

struct Replacement {
    name: u32,
    bytes: usize,
    dirty: bool,
}

impl Textures {
    fn private(&self, id: u32) -> bool {
        self.replacements.values().any(|r| r.name == id)
    }

    pub(super) fn for_pack() -> Option<Box<Self>> {
        pack::with_programmable_images(|_, images| (!images.is_empty()).then(Box::default))
    }

    pub(super) fn bind(&mut self, unit: u32, original: u32) {
        let slot = (unit - GL_TEXTURE0) as usize;
        if slot >= self.units.len() {
            self.units.resize(slot + 1, 0);
        }
        self.units[slot] = original;
        self.bound.retain(|&(u, _, _)| u != unit);
        if let Some(replacement) = self.replacements.get(&original) {
            self.bound.push((unit, original, replacement.name));
        }
    }
}

// Shared contexts can outlive the emulated EGL context.
impl Drop for Renderer {
    fn drop(&mut self) {
        let Some(edits) = self.edits.take() else {
            return;
        };
        if edits.replacements.is_empty() || self.host.make_programmable_current().is_err() {
            return;
        }
        for entry in edits.replacements.values() {
            if self.delete_edit(entry.name).is_err() {
                break;
            }
        }
    }
}

impl Renderer {
    fn delete_edit(&mut self, name: u32) -> Result<()> {
        invoke!(self, "glDeleteTextures", (1 => i32, &name => *const u32), ());
        Ok(())
    }

    pub(super) fn private_texture(&self, id: u32) -> bool {
        id != 0
            && (id == self.window_color
                || id == self.logical_color
                || self.edits.as_ref().is_some_and(|e| {
                    !e.replacements.is_empty()
                        && !self.guest_textures.contains(&id)
                        && e.private(id)
                }))
    }

    pub(in crate::gles2) fn enable_capture(&mut self) {
        self.edits.get_or_insert_with(Box::default).capture = true;
    }

    pub(in crate::gles2) fn record_textures(&mut self, sink: &pack::CaptureSink) {
        let Some(edits) = self.edits.as_mut().filter(|e| e.capture) else {
            return;
        };
        for (key, bytes) in edits.originals.values() {
            sink.record(pack::MaterialKey::programmable(*key), bytes.len(), || {
                bytes.clone()
            });
        }
        edits.recording = Some(sink.clone());
    }

    pub(in crate::gles2) fn samples(&self, tx: &std::sync::mpsc::Sender<Sample>) {
        let Some(edits) = &self.edits else { return };
        let mut items: Vec<_> = edits.originals.values().collect();
        items.sort_unstable_by_key(|(k, _)| (k.width, k.height, k.format, k.crc32));
        items.dedup_by_key(|(k, _)| *k);
        for (key, bytes) in items {
            if tx.send(Sample::programmable(*key, bytes.clone())).is_err() {
                break;
            }
        }
    }

    pub(in crate::gles2) fn pixels(&self, key: TextureKey) -> Option<Vec<u8>> {
        let (_, bytes) = self
            .edits
            .as_ref()?
            .originals
            .values()
            .find(|(k, _)| *k == key)?;
        key.decode_upload(bytes)
    }

    pub(super) fn render_target(&mut self, id: u32) -> Result<()> {
        if let Some(edits) = &mut self.edits {
            if self.guest_textures.contains(&id) {
                edits.targets.insert(id);
            }
            self.forget_texture(id)?;
        }
        Ok(())
    }

    pub(super) fn deleted_texture(&mut self, id: u32) -> Result<()> {
        if let Some(edits) = &mut self.edits {
            edits.targets.remove(&id);
            for t in &mut edits.units {
                if *t == id {
                    *t = 0;
                }
            }
            self.forget_texture(id)?;
        }
        Ok(())
    }

    fn forget_texture(&mut self, id: u32) -> Result<()> {
        let Some(e) = &mut self.edits else {
            return Ok(());
        };
        if let Some((key, data)) = e.originals.remove(&id) {
            e.captured -= data.len();
            // The game can reuse this name for unrelated pixels mid-drag.
            if matches!(&e.preview,Some(Preview::Tune(t)) if t.key==key)
                && !e.originals.values().any(|(k, _)| *k == key)
            {
                e.preview = None;
            }
        }
        if let Some(old) = e.replacements.remove(&id) {
            e.allocated -= old.bytes;
            e.bound.retain(|&(_, original, _)| original != id);
            self.delete_edit(old.name)?;
        }
        Ok(())
    }

    // A preview owns all replacements only when no installed pack is active.
    fn clear_preview_images(&mut self) -> Result<()> {
        let e = self.edits.as_mut().unwrap();
        e.bound.clear();
        e.allocated = 0;
        for entry in std::mem::take(&mut e.replacements).into_values() {
            self.delete_edit(entry.name)?;
        }
        Ok(())
    }

    fn start_preview(
        &mut self,
        key: TextureKey,
        image: &pocket_gles::Texture,
        preview: Preview,
    ) -> Result<()> {
        if pack::with_programmable_images(|_, images| !images.is_empty()) {
            return Err(error(
                "Disable the graphics pack and restart before previewing.",
            ));
        }
        let Some(e) = &mut self.edits else {
            return Err(error("Enable GLES 2.0 capture before launch."));
        };
        self.host.make_programmable_current().map_err(error)?;
        if e.preview.take().is_some() {
            self.clear_preview_images()?;
        }
        if let Err(err) = self.show_preview(key, image) {
            self.clear_preview_images()?;
            return Err(err);
        }
        self.edits.as_mut().unwrap().preview = Some(preview);
        Ok(())
    }

    fn show_preview(&mut self, key: TextureKey, image: &pocket_gles::Texture) -> Result<()> {
        let e = self.edits.as_ref().unwrap();
        let ids: Vec<_> = e
            .originals
            .iter()
            .filter_map(|(&id, (k, _))| (*k == key).then_some(id))
            .collect();
        if ids.is_empty() {
            return Err(error("Texture no longer available. Capture again."));
        }
        let bytes = image.rgba.len() * 2; // Conservative bound including rectangular mip chains.
        if bytes * ids.len() > pack::IMAGE_BUDGET {
            return Err(error("Preview exceeds texture budget."));
        }
        let restore = self.image_binding(TEXTURE_2D)?;
        for id in ids {
            self.install_edit(id, restore, image, bytes)?;
            if !self.edits.as_ref().unwrap().replacements.contains_key(&id) {
                return Err(error("Could not upload preview texture."));
            }
        }
        Ok(())
    }

    pub(in crate::gles2) fn highlight(&mut self, key: TextureKey) -> Result<()> {
        let mut marker = pocket_gles::Texture::default();
        marker.set_level(0, 1, 1, vec![255, 0, 255, 255]);
        self.start_preview(
            key,
            &marker,
            Preview::Highlight(Instant::now() + Duration::from_secs(4)),
        )
    }

    pub(in crate::gles2) fn tune(
        &mut self,
        rule: pack::Rule,
        (w, h, rgba): (u32, u32, Vec<u8>),
    ) -> Result<pack::LiveControl> {
        if !(1..=MATERIAL_PREVIEW_SIDE).contains(&w)
            || !(1..=MATERIAL_PREVIEW_SIDE).contains(&h)
            || rgba.len() != (w * h * 4) as usize
        {
            return Err(error("Invalid preview image."));
        }
        let mut source = pocket_gles::Texture::default();
        source.set_level(0, w, h, rgba);
        let mut image = source.clone();
        rule.bake_rgb(&mut image.rgba);
        let (control, updates) = std::sync::mpsc::channel();
        let tune = Tuning {
            key: rule.material.texture,
            source,
            updates,
            applied: Some(rule),
            pending: Some(rule),
            next: Instant::now() + INTERVAL,
        };
        self.start_preview(rule.material.texture, &image, Preview::Tune(Box::new(tune)))?;
        Ok(control)
    }

    // Poll once per presentation, never per draw. Dropping the editor cancels
    // pending changes immediately, even while the next upload is throttled.
    pub(super) fn poll_preview(&mut self) {
        let Some(mut preview) = self.edits.as_mut().and_then(|e| e.preview.take()) else {
            return;
        };
        match self.update_preview(&mut preview) {
            Ok(true) => {
                self.edits.as_mut().unwrap().preview = Some(preview);
                return;
            }
            Ok(false) => (),
            Err(err) => log::warn!("Preview ended: {err}"),
        }
        if let Err(err) = self.clear_preview_images() {
            log::warn!("Preview cleanup: {err}");
        }
    }

    fn update_preview(&mut self, preview: &mut Preview) -> Result<bool> {
        use std::sync::mpsc::TryRecvError;
        let now = Instant::now();
        let t = match preview {
            Preview::Highlight(until) => return Ok(now < *until),
            Preview::Tune(t) => t,
        };
        loop {
            match t.updates.try_recv() {
                Ok(rule) => t.pending = rule,
                Err(TryRecvError::Disconnected) => return Ok(false),
                Err(TryRecvError::Empty) => break,
            }
        }
        if t.pending == t.applied || (t.pending.is_some() && now < t.next) {
            return Ok(true);
        }
        self.clear_preview_images()?;
        if let Some(rule) = t.pending {
            let mut image = t.source.clone();
            rule.bake_rgb(&mut image.rgba);
            self.show_preview(t.key, &image)?;
            t.next = now + INTERVAL;
        }
        t.applied = t.pending;
        Ok(true)
    }

    pub(super) fn sampler_changed(&mut self, target: u32) {
        let Some(e) = &mut self.edits else { return };
        if target != TEXTURE_2D {
            return;
        }
        if let Some(&(_, id, _)) = e
            .bound
            .iter()
            .find(|&&(unit, _, _)| unit == self.active_texture)
        {
            e.replacements.get_mut(&id).unwrap().dirty = true;
        }
    }

    pub(super) fn watch_write(&self, target: u32, width: i32, height: i32) -> bool {
        target == TEXTURE_2D
            && width > 0
            && height > 0
            && self
                .edits
                .as_ref()
                .is_some_and(|e| !e.originals.is_empty() || !e.replacements.is_empty())
    }

    pub(super) fn invalidate_image(&mut self) -> Result<()> {
        let id = self.image_binding(TEXTURE_2D)?;
        self.forget_texture(id)
    }

    // Only complete, tightly packed base uploads are candidates. Never fingerprint a draw.
    pub(super) fn static_image(
        &mut self,
        w: i32,
        h: i32,
        format: u32,
        data: Option<&[u8]>,
    ) -> Result<()> {
        let id = self.image_binding(TEXTURE_2D)?;
        self.forget_texture(id)?;
        let Some(data) = data else { return Ok(()) };
        if id == 0
            || self.edits.as_ref().unwrap().targets.contains(&id)
            || !(1..=pack::MAX_IMAGE_SIDE as i32).contains(&w)
            || !(1..=pack::MAX_IMAGE_SIDE as i32).contains(&h)
        {
            return Ok(());
        }
        let (w, h) = (w as u32, h as u32);
        let expected = match format {
            RGBA => Some((w * h * 4) as usize),
            0x1907 => Some((w * h * 3) as usize),
            GL_ATC_RGB_AMD
            | GL_ATC_RGBA_EXPLICIT_ALPHA_AMD
            | GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD => {
                pocket_gles::texture::compressed_image_size(format, w, h)
            }
            _ => None,
        };
        if expected != Some(data.len()) {
            return Ok(());
        }
        let edits = self.edits.as_mut().unwrap();
        if edits
            .recording
            .as_ref()
            .is_some_and(pack::CaptureSink::expired)
        {
            edits.recording = None;
        }
        let recording = edits.recording.is_some();
        let capture = edits.capture
            && edits.originals.len() < 128
            && edits.captured + data.len() <= pack::CAPTURE_BUDGET;
        pack::with_programmable_images(|rules, images| {
            if !capture
                && !recording
                && !images.iter().any(|(i, _)| {
                    let t = rules[*i].material.texture;
                    (t.width, t.height, t.format) == (w, h, format)
                })
            {
                return Ok(());
            }
            let key = TextureKey::from_bytes(w, h, format, data);
            if capture {
                let edits = self.edits.as_mut().unwrap();
                edits.captured += data.len();
                edits.originals.insert(id, (key, data.into()));
            }
            let edits = self.edits.as_ref().unwrap();
            if let Some(sink) = &edits.recording {
                sink.record(pack::MaterialKey::programmable(key), data.len(), || {
                    edits
                        .originals
                        .get(&id)
                        .map_or_else(|| data.into(), |(_, bytes)| bytes.clone())
                });
            }
            if let Some((_, image)) = images
                .iter()
                .find(|(i, _)| rules[*i].material.texture == key)
            {
                self.upload_edit(id, key, image)?;
            }
            Ok(())
        })
    }

    fn upload_edit(
        &mut self,
        id: u32,
        key: TextureKey,
        image: &pocket_gles::Texture,
    ) -> Result<()> {
        let bytes = pack::image_bytes(key, image.width, image.height).map_err(error)?;
        if self.edits.as_ref().unwrap().allocated + bytes > pack::IMAGE_BUDGET {
            return Ok(());
        }
        self.install_edit(id, id, image, bytes)
    }

    fn install_edit(
        &mut self,
        id: u32,
        restore: u32,
        image: &pocket_gles::Texture,
        bytes: usize,
    ) -> Result<()> {
        self.preserve_native_errors()?;
        let mut name = 0u32;
        invoke!(self,"glGenTextures",(1=>i32,&mut name=>*mut u32),());
        if name == 0 {
            invoke!(self, "glGetError", (), u32);
            return Ok(());
        }
        invoke!(self,"glBindTexture",(TEXTURE_2D=>u32,name=>u32),());
        invoke!(self,"glPixelStorei",(0x0cf5=>u32,1=>i32),());
        for (level, w, h, rgba) in std::iter::once((0, image.width, image.height, &image.rgba))
            .chain(image.mipmaps.iter().map(|(&l, (w, h, v))| (l, *w, *h, v)))
        {
            invoke!(self,"glTexImage2D",(TEXTURE_2D=>u32,level as i32=>i32,RGBA as i32=>i32,w as i32=>i32,h as i32=>i32,0=>i32,RGBA=>u32,UNSIGNED_BYTE=>u32,rgba.as_ptr().cast()=>*const c_void),());
        }
        if image.mipmaps.is_empty() && (image.width > 1 || image.height > 1) {
            invoke!(self,"glGenerateMipmap",(TEXTURE_2D=>u32),());
        }
        invoke!(self,"glPixelStorei",(0x0cf5=>u32,self.unpack as i32=>i32),());
        invoke!(self,"glBindTexture",(TEXTURE_2D=>u32,restore=>u32),());
        if invoke!(self, "glGetError", (), u32) != 0 {
            self.delete_edit(name)?;
            log::warn!("Could not upload GLES2 replacement for texture {}", id);
            return Ok(());
        }
        let e = self.edits.as_mut().unwrap();
        e.allocated += bytes;
        e.replacements.insert(
            id,
            Replacement {
                name,
                bytes,
                dirty: true,
            },
        );
        if restore == id {
            e.bind(self.active_texture, id);
        }
        for (i, &other) in e.units.iter().enumerate() {
            let unit = GL_TEXTURE0 + i as u32;
            if other == id && unit != self.active_texture {
                e.bound.push((unit, id, name));
            }
        }
        Ok(())
    }

    #[inline]
    pub(super) fn draw_elements(
        &mut self,
        mode: u32,
        count: i32,
        kind: u32,
        address: u32,
    ) -> Result<()> {
        let indices = address as usize as *const c_void;
        self.edited_draw(|r| {
            invoke!(r, "glDrawElements", (mode => u32, count => i32, kind => u32, indices => *const c_void), ());
            Ok(())
        })
    }
    // Keep host-only names bound strictly within a draw, including the error path.
    // Sampler state only needs a refresh after a guest parameter change.
    #[inline]
    pub(super) fn edited_draw(&mut self, draw: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if self.edits.as_ref().is_none_or(|e| e.bound.is_empty()) {
            return draw(self);
        }
        let mut active = self.active_texture;
        let mut edits = self.edits.take().unwrap();
        let result = (|| {
            for &(unit, original, name) in &edits.bound {
                if active != unit {
                    invoke!(self,"glActiveTexture",(unit=>u32),());
                    active = unit;
                }
                let entry = edits.replacements.get_mut(&original).unwrap();
                let mut params = [0i32; 4];
                if entry.dirty {
                    for (i, p) in params.iter_mut().enumerate() {
                        invoke!(self,"glGetTexParameteriv",(TEXTURE_2D=>u32,0x2800+i as u32=>u32,p=>*mut i32),());
                    }
                }
                invoke!(self,"glBindTexture",(TEXTURE_2D=>u32,name=>u32),());
                if entry.dirty {
                    for (i, p) in params.into_iter().enumerate() {
                        invoke!(self,"glTexParameteri",(TEXTURE_2D=>u32,0x2800+i as u32=>u32,p=>i32),());
                    }
                    entry.dirty = false;
                }
            }
            draw(self)
        })();
        for &(unit, original, _) in &edits.bound {
            if active != unit {
                invoke!(self,"glActiveTexture",(unit=>u32),());
                active = unit;
            }
            invoke!(self,"glBindTexture",(TEXTURE_2D=>u32,original=>u32),());
        }
        if active != self.active_texture {
            invoke!(self,"glActiveTexture",(self.active_texture=>u32),());
        }
        self.edits = Some(edits);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hd_pack(key: TextureKey) -> pack::Scope {
        let desc = serde_json::json!({"version":1,"game":"test","material":pack::MaterialKey::programmable(key),"color":[[1,0,0],[0,1,0],[0,0,1]]});
        let mut pack = pack::parse(desc.to_string().as_bytes()).unwrap();
        pack.replace_texture(0, 8, 8, vec![42; 8 * 8 * 4]).unwrap();
        pack::enter(Some(pack), false)
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn recording_tracks_resident_and_redefined_images_after_deletion() -> Result<()> {
        let mut r = Renderer::new(16, 16, 1)?;
        r.enable_capture();
        let mut id = 0u32;
        invoke!(r,"glGenTextures",(1=>i32,&mut id=>*mut u32),());
        invoke!(r,"glBindTexture",(TEXTURE_2D=>u32,id=>u32),());
        r.static_image(2, 2, RGBA, Some(&[1; 16]))?;
        let target = std::sync::Arc::default();
        r.record_textures(&pack::CaptureSink::new(&target, None));
        for n in [2, 2, 1] {
            r.static_image(2, 2, RGBA, Some(&[n; 16]))?;
        }
        r.deleted_texture(id)?;
        let batch = target.lock().unwrap();
        assert_eq!(
            (batch.originals.len(), batch.materials.len(), batch.bytes),
            (2, 2, 32)
        );
        for n in [1, 2] {
            let key = TextureKey::from_bytes(2, 2, RGBA, &[n; 16]);
            assert_eq!(key.decode_upload(&batch.originals[&key]).unwrap(), [n; 16]);
            assert!(r.pixels(key).is_none());
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn hd_texture_preserves_guest_binding_and_invalidates_on_write() -> Result<()> {
        let data = [255u8; 4 * 4 * 4];
        let key = TextureKey::from_bytes(4, 4, RGBA, &data);
        let _scope = hd_pack(key);
        let mut r = Renderer::new(16, 16, 1)?;
        r.enable_capture();
        let mut id = 0u32;
        invoke!(r,"glGenTextures",(1=>i32,&mut id=>*mut u32),());
        invoke!(r,"glBindTexture",(TEXTURE_2D=>u32,id=>u32),());
        invoke!(r,"glTexImage2D",(TEXTURE_2D=>u32,0=>i32,RGBA as i32=>i32,4=>i32,4=>i32,0=>i32,RGBA=>u32,UNSIGNED_BYTE=>u32,data.as_ptr().cast()=>*const c_void),());
        r.static_image(4, 4, RGBA, Some(&data))?;
        assert!(r.highlight(key).is_err());
        assert_eq!(r.pixels(key).unwrap(), data);
        let (tx, rx) = std::sync::mpsc::channel();
        r.samples(&tx);
        assert_eq!(rx.try_recv().unwrap().thumbnail().unwrap().1, data);
        r.edited_draw(|gl|{
            assert_ne!(gl.image_binding(TEXTURE_2D)?,id);
            if !gl.host.es {
                for (level,expected) in [8,4,2,1].into_iter().enumerate(){
                    let mut w=0i32;
                    invoke!(gl,"glGetTexLevelParameteriv",(TEXTURE_2D=>u32,level as i32=>i32,0x1000=>u32,&mut w=>*mut i32),());
                    assert_eq!(w,expected);
                }
            }
            Ok(())
        })?;
        assert_eq!(r.image_binding(TEXTURE_2D)?, id);
        r.invalidate_image()?;
        assert!(r.pixels(key).is_none());
        r.edited_draw(|gl| {
            assert_eq!(gl.image_binding(TEXTURE_2D)?, id);
            Ok(())
        })?;
        assert_eq!(invoke!(r, "glGetError", (), u32), 0);
        Ok(())
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn highlight_expires_without_changing_captures_or_guest_bindings() -> Result<()> {
        let mut r = Renderer::new(16, 16, 1)?;
        r.enable_capture();
        let data = [32; 64];
        let key = TextureKey::from_bytes(4, 4, RGBA, &data);
        let mut ids = [0u32; 3];
        invoke!(r,"glGenTextures",(3=>i32,ids.as_mut_ptr()=>*mut u32),());
        for id in ids {
            invoke!(r,"glBindTexture",(TEXTURE_2D=>u32,id=>u32),());
            r.edits.as_mut().unwrap().bind(GL_TEXTURE0, id);
            if id != ids[2] {
                r.static_image(4, 4, RGBA, Some(&data))?;
            }
        }
        r.highlight(key)?;
        assert_eq!(r.image_binding(TEXTURE_2D)?, ids[2]);
        assert_eq!(r.edits.as_ref().unwrap().replacements.len(), 2);
        assert!(r.edits.as_ref().unwrap().bound.is_empty());
        r.deleted_texture(ids[0])?;
        r.highlight(key)?;
        r.edits.as_mut().unwrap().preview = Some(Preview::Highlight(Instant::now()));
        r.poll_preview();
        assert!(r.edits.as_ref().unwrap().replacements.is_empty());
        assert_eq!(r.pixels(key).unwrap(), data);
        assert_eq!(r.image_binding(TEXTURE_2D)?, ids[2]);
        Ok(())
    }

    #[test]
    #[ignore = "requires native OpenGL"]
    fn tune_coalesces_updates_restores_original_and_cancels_pending_edits() -> Result<()> {
        let mut r = Renderer::new(16, 16, 1)?;
        r.enable_capture();
        let data = [121u8; 64];
        let key = TextureKey::from_bytes(4, 4, RGBA, &data);
        let mut rule = pack::Rule {
            material: pack::MaterialKey::programmable(key),
            color: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            mask: None,
            highlights: None,
            highlight_tuning: None,
            adjustments: None,
        };
        let mut id = 0u32;
        invoke!(r,"glGenTextures",(1=>i32,&mut id=>*mut u32),());
        invoke!(r,"glBindTexture",(TEXTURE_2D=>u32,id=>u32),());
        invoke!(r,"glTexImage2D",(TEXTURE_2D=>u32,0=>i32,RGBA as i32=>i32,4=>i32,4=>i32,0=>i32,RGBA=>u32,UNSIGNED_BYTE=>u32,data.as_ptr().cast()=>*const c_void),());
        r.static_image(4, 4, RGBA, Some(&data))?;
        assert!(r.tune(rule, (257, 1, vec![0; 257 * 4])).is_err());
        let control = r.tune(rule, (4, 4, data.to_vec()))?;
        let tuning = |r: &mut Renderer, next: Instant| {
            let Some(Preview::Tune(t)) = &mut r.edits.as_mut().unwrap().preview else {
                panic!()
            };
            t.next = next;
            t.applied
        };
        let later = Instant::now() + Duration::from_secs(60);
        let initial = tuning(&mut r, later);
        for i in 1..=12 {
            rule.color[0][0] = i as f32 / 20.;
            control.send(Some(rule)).unwrap();
        }
        r.poll_preview();
        assert_eq!(tuning(&mut r, Instant::now()), initial);
        r.poll_preview();
        assert_eq!(tuning(&mut r, later), Some(rule));
        r.edited_draw(|gl| {
            assert_ne!(gl.image_binding(TEXTURE_2D)?, id);
            Ok(())
        })?;
        control.send(None).unwrap();
        r.poll_preview();
        assert!(r.edits.as_ref().unwrap().bound.is_empty());
        assert_eq!(r.image_binding(TEXTURE_2D)?, id);
        control.send(Some(rule)).unwrap();
        drop(control);
        r.poll_preview();
        let e = r.edits.as_ref().unwrap();
        assert!(e.preview.is_none() && e.replacements.is_empty());
        assert_eq!(e.allocated, 0);
        assert_eq!(r.pixels(key).unwrap(), data);
        let control = r.tune(rule, (4, 4, data.to_vec()))?;
        r.invalidate_image()?;
        assert!(control.send(Some(rule)).is_err());
        assert!(r.edits.as_ref().unwrap().bound.is_empty());
        assert_eq!(invoke!(r, "glGetError", (), u32), 0);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "requires native OpenGL"]
    fn guest_writes_and_restored_bindings_preserve_static_texture_rules() -> Result<()> {
        use super::super::uniforms::native_tests::call;
        let (mut cpu, mut kernel, _) = crate::bluetooth::tests::setup();
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "libglesv2.dll".into(),
            binding: pocket_pe::ImportBinding::Name("glTexImage2D".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let data = [255u8; 4 * 4 * 4];
        let key = TextureKey::from_bytes(4, 4, RGBA, &data);
        let _scope = hd_pack(key);
        let mut r = Renderer::new(16, 16, 1)?;
        r.enable_capture();
        ctx.cpu.write_mem(0x2000, &data)?;
        let upload = [TEXTURE_2D, 0, RGBA, 4, 4, 0, RGBA, UNSIGNED_BYTE, 0x2000];
        call(&mut r, &mut ctx, "glGenTextures", &[2, 0x1000])?;
        let target = ctx.cpu.read_u32_le(0x1000)?;
        let texture = ctx.cpu.read_u32_le(0x1004)?;
        call(&mut r, &mut ctx, "glGenFramebuffers", &[1, 0x1008])?;
        let fbo = ctx.cpu.read_u32_le(0x1008)?;
        let mut run = |r: &mut Renderer, name: &str, args: &[u32]| call(r, &mut ctx, name, args);
        run(&mut r, "glBindFramebuffer", &[FRAMEBUFFER, fbo])?;
        run(&mut r, "glBindTexture", &[TEXTURE_2D, target])?;
        run(&mut r, "glTexImage2D", &upload)?;
        run(
            &mut r,
            "glFramebufferTexture2D",
            &[FRAMEBUFFER, 0x8ce0, TEXTURE_2D, target, 0],
        )?;
        assert!(r.pixels(key).is_none());
        for unit in [GL_TEXTURE0, GL_TEXTURE0 + 1] {
            run(&mut r, "glActiveTexture", &[unit])?;
            run(&mut r, "glBindTexture", &[TEXTURE_2D, texture])?;
        }
        run(&mut r, "glTexImage2D", &upload)?;
        let native = r.image_binding(TEXTURE_2D)?;
        r.edited_draw(|_| Ok(()))?;
        run(&mut r, "glGetTexParameteriv", &[TEXTURE_2D, 0x2800, 0x100c])?;
        assert!(!r.edits.as_ref().unwrap().replacements[&native].dirty);
        run(
            &mut r,
            "glFramebufferTexture2D",
            &[FRAMEBUFFER, 0, TEXTURE_2D, texture, 0],
        )?;
        assert_ne!(run(&mut r, "glGetError", &[])?, 0);
        for (x, width, expected) in [(0, 0, 0), (4, 1, 0x0501), (0, 1, 0)] {
            assert_eq!(r.pixels(key).unwrap(), data);
            run(
                &mut r,
                "glTexSubImage2D",
                &[TEXTURE_2D, 0, x, 0, width, 1, RGBA, UNSIGNED_BYTE, 0x2000],
            )?;
            assert_eq!(run(&mut r, "glGetError", &[])?, expected);
        }
        assert!(r.pixels(key).is_none());
        let saved = r.capture_context().map_err(error)?;
        let mut restored = saved.restore(1).map_err(error)?;
        run(&mut restored, "glTexImage2D", &upload)?;
        assert_eq!(restored.edits.as_ref().unwrap().bound.len(), 2);
        run(&mut restored, "glBindTexture", &[TEXTURE_2D, target])?;
        run(&mut restored, "glTexImage2D", &upload)?;
        assert_eq!(restored.edits.as_ref().unwrap().bound.len(), 1);
        assert_eq!(run(&mut restored, "glGetError", &[])?, 0);
        Ok(())
    }
}
