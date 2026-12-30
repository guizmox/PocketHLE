//! Persistence for the emulated EGL session. IDs are guest handles and
//! internal object names. All native objects are rebuilt on the destination.

use super::*;
use pocket_gles::context::{
    ContextSnapshot, EglSurfaceSnapshot as SurfaceSnapshot, SharedObjectsSnapshot,
};

#[derive(serde::Serialize, serde::Deserialize)]
pub struct EglSessionSnapshot {
    loaded_context: ContextSnapshot,
    loaded_surface: SurfaceSnapshot,
    contexts: BTreeMap<u32, SavedContext>,
    groups: BTreeMap<u32, SharedObjectsSnapshot>,
    images: BTreeMap<u32, SavedImage>,
    threads: HashMap<usize, egl_context::EglThread>,
    initialized: bool,
    surface_format: EglSurfaceFormat,
    config_locked: bool,
    current: u32,
    loaded: u32,
    next_context: u32,
    next_group: u32,
    thread: usize,
    active: u32,
    draw: u32,
    read: u32,
    bound: bool,
    next: u32,
    window_issued: bool,
    error: u32,
    pack: usize,
    unpack: usize,
    policy: u8,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedImage {
    config: u32,
    width: u32,
    height: u32,
    pixmap: Option<u32>,
    window: Option<u32>,
    largest: bool,
    mipmap: bool,
    deleted: bool,
    buffers: Option<SurfaceSnapshot>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedContext {
    config: u32,
    state: Option<ContextSnapshot>,
    group: u32,
    deleted: bool,
    ever_bound: bool,
    owner: Option<usize>,
    pack: usize,
    unpack: usize,
}

/// Run between guest calls on the execution thread. Never switch the guest
/// binding during capture, including when an offscreen context is parked.
pub fn capture_egl_session() -> Result<EglSessionSnapshot, String> {
    let mut reader = None;
    SURFACES.with(|surfaces| {
        let surfaces = surfaces.borrow();
        with_ctx(|active| {
            let contexts = surfaces
                .contexts
                .iter()
                .map(|(&handle, record)| {
                    Ok((
                        handle,
                        SavedContext {
                            config: record.config,
                            state: record
                                .state
                                .as_ref()
                                .map(|c| c.capture_state(&mut reader))
                                .transpose()?,
                            group: record.group,
                            deleted: record.deleted,
                            ever_bound: record.ever_bound,
                            owner: record.owner,
                            pack: record.pack,
                            unpack: record.unpack,
                        },
                    ))
                })
                .collect::<Result<_, String>>()?;
            let groups = surfaces
                .groups
                .iter()
                .map(|(&id, objects)| {
                    objects
                        .capture_snapshot(&mut reader)
                        .map(|objects| (id, objects))
                })
                .collect::<Result<_, _>>()?;
            let images = surfaces
                .images
                .iter()
                .map(|(&handle, image)| {
                    Ok((
                        handle,
                        SavedImage {
                            config: image.config,
                            width: image.width,
                            height: image.height,
                            pixmap: image.pixmap,
                            window: image.window,
                            largest: image.largest,
                            mipmap: image.mipmap,
                            deleted: image.deleted,
                            buffers: image
                                .buffers
                                .as_ref()
                                .map(SurfaceBuffers::capture_egl_snapshot)
                                .transpose()?,
                        },
                    ))
                })
                .collect::<Result<_, String>>()?;
            Ok(EglSessionSnapshot {
                loaded_context: active.capture_state(&mut reader)?,
                loaded_surface: active.capture_egl_surface()?,
                contexts,
                groups,
                images,
                threads: surfaces.threads.clone(),
                initialized: surfaces.initialized,
                surface_format: surfaces.surface_format,
                config_locked: surfaces.config_locked,
                current: surfaces.current,
                loaded: surfaces.loaded,
                next_context: surfaces.next_context,
                next_group: surfaces.next_group,
                thread: surfaces.thread,
                active: surfaces.active,
                draw: surfaces.draw,
                read: surfaces.read,
                bound: surfaces.bound,
                next: surfaces.next,
                window_issued: surfaces.window_issued,
                error: EGL_ERROR.with(Cell::get),
                pack: PACK_ALIGNMENT.with(Cell::get),
                unpack: UNPACK_ALIGNMENT.with(Cell::get),
                policy: active.render_resolution_policy(),
            })
        })
    })
}

impl EglSessionSnapshot {
    /// Recreate the graph of guest contexts, surfaces and shared resources.
    /// Keep the current session intact until all new native resources exist.
    pub fn restore(mut self) -> Result<(), String> {
        self.validate()?;
        // Older sessions allocated a native renderer before eglInitialize.
        // Only the untouched bootstrap surface can use the current lazy path.
        // The context keeps its requested backend and resolution policy.
        if !self.initialized
            && !self.config_locked
            && !self.window_issued
            && !self.bound
            && self.contexts.is_empty()
            && self.groups.is_empty()
            && self.images.len() == 1
            && self.active == SURFACE_HANDLE
            && self.images.get(&SURFACE_HANDLE).is_some_and(|image| {
                image.window.is_none() && image.pixmap.is_none() && image.buffers.is_none()
            })
        {
            self.loaded_surface.discard_native_attachment();
        }
        let mut context = self.loaded_context.restore()?;
        let contexts = self
            .contexts
            .into_iter()
            .map(|(id, record)| {
                Ok((
                    id,
                    egl_context::EglContext {
                        config: record.config,
                        state: record.state.map(ContextSnapshot::restore).transpose()?,
                        group: record.group,
                        deleted: record.deleted,
                        ever_bound: record.ever_bound,
                        owner: record.owner,
                        pack: record.pack,
                        unpack: record.unpack,
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        let groups = self
            .groups
            .into_iter()
            .map(|(id, objects)| objects.restore(context.driver).map(|objects| (id, objects)))
            .collect::<Result<_, _>>()?;
        let restore_surface =
            |b: SurfaceSnapshot| b.restore_for_driver(self.policy, context.driver);
        let images = self
            .images
            .into_iter()
            .map(|(id, image)| {
                Ok((
                    id,
                    EglImage {
                        config: image.config,
                        width: image.width,
                        height: image.height,
                        pixmap: image.pixmap,
                        window: image.window,
                        largest: image.largest,
                        mipmap: image.mipmap,
                        deleted: image.deleted,
                        buffers: image.buffers.map(restore_surface).transpose()?,
                    },
                ))
            })
            .collect::<Result<_, String>>()?;

        let mut surface = restore_surface(self.loaded_surface)?;
        context.park_surface(&mut surface);
        let mut restored = EglSurfaces {
            initialized: self.initialized,
            driver: context.driver,
            surface_format: self.surface_format,
            config_locked: self.config_locked,
            contexts,
            groups,
            current: self.current,
            loaded: self.loaded,
            next_context: self.next_context,
            next_group: self.next_group,
            thread: self.thread,
            threads: self.threads,
            context_alive: false,
            context_deleted: false,
            context_ever_bound: false,
            images,
            active: self.active,
            draw: self.draw,
            read: self.read,
            bound: self.bound,
            next: self.next,
            window_issued: self.window_issued,
        };
        restored.refresh_context_flags();
        SHARED_WINDOW.with(|s| s.take());
        with_ctx(|slot| *slot = context);
        SURFACES.with(|slot| *slot.borrow_mut() = restored);
        egl_context::set_thread(self.thread);
        EGL_ERROR.with(|slot| slot.set(self.error));
        PACK_ALIGNMENT.with(|slot| slot.set(self.pack));
        UNPACK_ALIGNMENT.with(|slot| slot.set(self.unpack));
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        let valid_context = |handle: u32| handle == 0 || self.contexts.contains_key(&handle);
        let valid_surface = |handle: u32| handle == 0 || self.images.contains_key(&handle);
        let valid_alignment = |value| matches!(value, 1 | 2 | 4 | 8);
        if !valid_context(self.loaded)
            || !valid_context(self.current)
            || !valid_surface(self.active)
            || !valid_surface(self.draw)
            || !valid_surface(self.read)
            || !valid_alignment(self.pack)
            || !valid_alignment(self.unpack)
            || self.contexts.iter().any(|(&id, context)| {
                SurfaceSpec::lookup(context.config).is_none()
                    || !self.groups.contains_key(&context.group)
                    || !valid_alignment(context.pack)
                    || !valid_alignment(context.unpack)
                    || (id == self.loaded) != context.state.is_none()
            })
            || self.images.len() > MAX_SURFACES
            || !within_surface_budget(self.images.values().map(|i| (i.width, i.height, i.config)))
            || (self.active == 0 && self.loaded_surface.sample_count() != 0)
            || self.images.iter().any(|(&id, image)| {
                let Some(spec) = SurfaceSpec::lookup(image.config) else {
                    return true;
                };
                let surface = match (&image.buffers, id == self.active) {
                    (None, true) => &self.loaded_surface,
                    (Some(parked), false) => parked,
                    _ => return true,
                };
                surface.dimensions() != (image.width, image.height)
                    || surface.sample_count() != spec.samples
                    || (surface.sample_count() != 0 && image.pixmap.is_some())
            })
            || self.threads.values().any(|thread| {
                !valid_context(thread.context)
                    || !valid_surface(thread.draw)
                    || !valid_surface(thread.read)
            })
        {
            return Err("invalid saved EGL object graph".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_mismatched_active_and_parked_multisample_metadata() {
        let _guard = super::super::tests::guard();
        reset_for_test(8, 8);
        set_driver(GlesDriver::Intel2700G);
        let parked = allocate_surface(4, 4, None, egl_config::CONFIG_MSAA_2X);
        assert_ne!(parked, EGL_NO_SURFACE);
        let mut state = capture_egl_session().unwrap();
        // The live display no longer offers Intel handles. Validation must
        // still describe the saved planes without borrowing SURFACES again.
        set_driver(GlesDriver::Generic);
        SURFACES.with(|slot| {
            let _borrow = slot.borrow_mut();
            state.validate().unwrap();
        });
        state.images.get_mut(&parked).unwrap().config = egl_config::CONFIG_MSAA_4X;
        assert!(state.validate().is_err());
        state.images.get_mut(&parked).unwrap().config = egl_config::CONFIG_MSAA_2X;
        state.images.get_mut(&SURFACE_HANDLE).unwrap().config = egl_config::CONFIG_MSAA_2X;
        assert!(state.validate().is_err());
        reset_for_session();
    }

    #[test]
    fn unknown_handles_cannot_masquerade_as_single_sample_images() {
        let _guard = super::super::tests::guard();
        reset_for_test(8, 8);
        let parked = allocate_surface(4, 4, None, CONFIG_HANDLE);
        let mut state = capture_egl_session().unwrap();
        state.validate().unwrap();
        for handle in [parked, SURFACE_HANDLE] {
            let saved = state.images[&handle].config;
            state.images.get_mut(&handle).unwrap().config = 0xdead;
            assert!(state.validate().is_err());
            state.images.get_mut(&handle).unwrap().config = saved;
        }
        state.contexts.values_mut().next().unwrap().config = 0xdead;
        assert!(state.validate().is_err());
        reset_for_session();
    }

    #[test]
    fn budget_counts_resolved_color_and_each_sample_plane() {
        let msaa = (1024, 1024, egl_config::CONFIG_MSAA_2X);
        let single = (1024, 1024, CONFIG_HANDLE);
        let four = (1024, 512, egl_config::CONFIG_MSAA_4X);
        let half = (1024, 512, CONFIG_RGBA_HANDLE);
        assert!(within_surface_budget([four, single, half].into_iter()));
        assert!(!within_surface_budget(
            [four, single, half, (1, 1, CONFIG_HANDLE)].into_iter()
        ));
        assert!(!within_surface_budget([(1, 1, 0xdead)].into_iter()));
        assert!(within_surface_budget([msaa, single].into_iter()));
        assert!(!within_surface_budget(
            [msaa, single, (1, 1, CONFIG_HANDLE)].into_iter()
        ));
        assert!(!within_surface_budget(
            [(u32::MAX, 1, egl_config::CONFIG_MSAA_4X)].into_iter()
        ));
    }
}
