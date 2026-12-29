//! NVIDIA procedure tables. The same names gate lookups and direct imports.
use super::*;
use crate::Handler;
use pocket_gles::{
    GL_ARRAY_BUFFER, GL_ELEMENT_ARRAY_BUFFER, GL_INVALID_ENUM, GL_INVALID_OPERATION,
    GL_INVALID_VALUE,
};

type Entry = (&'static str, Handler);

// Driver 3700 uses the unsuffixed names. The other seven are already in GLES 1.1.
const BUFFER_PROCS: &[Entry] = &[
    ("glGetBufferSubData", es11::get_buffer_sub_data),
    ("glGetBufferPointerv", buffer_pointer),
    ("glMapBuffer", map_buffer),
    ("glUnmapBuffer", unmap_buffer),
];

const OES_BUFFER_PROCS: &[Entry] = &[
    ("glGetBufferParameterivOES", es11::get_buffer),
    ("glIsBufferOES", es11::is_buffer),
    ("glGenBuffersOES", gl_gen_buffers),
    ("glDeleteBuffersOES", gl_delete_buffers),
    ("glBindBufferOES", gl_bind_buffer),
    ("glBufferDataOES", gl_buffer_data),
    ("glBufferSubDataOES", gl_buffer_sub_data),
    ("glGetBufferSubDataOES", es11::get_buffer_sub_data),
    ("glGetBufferPointervOES", buffer_pointer),
    ("glMapBufferOES", map_buffer),
    ("glUnmapBufferOES", unmap_buffer),
];

const RESIDENCE_PROCS: &[Entry] = &[
    ("glAreTexturesResidentNV", textures_resident),
    ("glAreBuffersResidentNV", buffers_resident),
];

type Supported = fn(&CallCtx<'_>) -> bool;

const GROUPS: &[(&[Entry], Supported)] = &[
    (nv_state::ATTRIB_PROCS, |_| driver().supports_combiners()),
    (nv_state::DRAW_PROCS, |_| driver().supports_ar11()),
    (RESIDENCE_PROCS, |_| driver().supports_ar11()),
    (OES_BUFFER_PROCS, |_| driver().supports_ar11()),
    (BUFFER_PROCS, |ctx| {
        driver() == GlesDriver::Companion || (driver().supports_ar11() && split_sc15(ctx))
    }),
];

pub(super) fn lookup(name: &str) -> Option<(Handler, Supported)> {
    GROUPS.iter().find_map(|&(entries, supported)| {
        entries
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, f)| (*f, supported))
    })
}

pub(super) fn register(d: &mut WinCeDispatcher) {
    for &(entries, _) in GROUPS {
        for &(name, _) in entries {
            d.register_handler("libgles_cm.dll", name, dispatch);
        }
    }
}

fn dispatch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name = match ctx.thunk.binding {
        pocket_pe::ImportBinding::Ordinal(n) => ctx
            .kernel
            .gles_local_ordinals
            .get("libgles_cm.dll")
            .and_then(|table| table.get(&n))
            .map(|name| name.as_str().into())
            .unwrap_or_else(|| crate::import_name(ctx.thunk)),
        _ => crate::import_name(ctx.thunk),
    };
    match lookup(&name) {
        Some((f, supported)) if supported(ctx) => f(ctx),
        _ => {
            with_ctx(|c| c.set_error(GL_INVALID_OPERATION));
            Ok(VOID)
        }
    }
}

// The drivers distinguish an invalid target from an unbound buffer.
pub(super) fn bound_buffer(target: u32) -> bool {
    with_ctx(|c| {
        let binding = match target {
            GL_ARRAY_BUFFER => c.array_buffer,
            GL_ELEMENT_ARRAY_BUFFER => c.element_array_buffer,
            _ => {
                c.set_error(GL_INVALID_ENUM);
                return false;
            }
        };
        if binding == 0 {
            c.set_error(GL_INVALID_VALUE);
        }
        binding != 0
    })
}

// None of the WinCE drivers maps guest memory. Only the split SC15 DLL
// reports INVALID_OPERATION for a map request on a bound buffer.
fn map_buffer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if bound_buffer(ctx.arg_u32(0)?) && driver().supports_ar11() && split_sc15(ctx) {
        with_ctx(|c| c.set_error(GL_INVALID_OPERATION));
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn unmap_buffer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if bound_buffer(ctx.arg_u32(0)?) {
        with_ctx(|c| c.set_error(GL_INVALID_OPERATION));
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn buffer_pointer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (target, pname, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if !bound_buffer(target) {
        return Ok(VOID);
    }
    if out == 0 {
        with_ctx(|c| c.set_error(GL_INVALID_VALUE));
    } else if pname != 0x88bd {
        // GL_BUFFER_MAP_POINTER
        with_ctx(|c| c.set_error(GL_INVALID_ENUM));
    } else {
        ctx.cpu.prepare_guest_write(out, 4)?;
        ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    }
    Ok(VOID)
}

fn textures_resident(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    resident(ctx, Context::is_texture)
}

fn buffers_resident(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    resident(ctx, Context::is_buffer)
}

// Every live object keeps backing storage. SC15 leaves the result array
// untouched when all names are resident, including an empty request.
fn resident(
    ctx: &mut CallCtx<'_>,
    live: fn(&Context, u32) -> bool,
) -> Result<DispatchOutcome, KernelError> {
    let (count, ptr) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    if count == 0 {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if ptr == 0 || count > (u32::MAX - ptr + 1) / 4 {
        with_ctx(|c| c.set_error(GL_INVALID_VALUE));
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu
        .check_guest_access(ptr, count * 4, pocket_cpu::Prot::READ)?;
    let mut names = [0u8; 256];
    let mut offset = 0;
    while offset < count * 4 {
        let bytes = (count * 4 - offset).min(names.len() as u32);
        let chunk = &mut names[..bytes as usize];
        ctx.cpu.read_mem_into(ptr + offset, chunk)?;
        if !with_ctx(|c| {
            chunk
                .as_chunks::<4>()
                .0
                .iter()
                .all(|n| live(c, u32::from_le_bytes(*n)))
        }) {
            with_ctx(|c| c.set_error(GL_INVALID_VALUE));
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        offset += bytes;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gles::tests::{call, fresh_cpu, guard, write_egl_attributes, SCRATCH},
        gx::tests::fresh_kernel,
    };
    use pocket_cpu::Cpu;
    use pocket_gles::{
        EGL_BAD_ALLOC, EGL_BAD_ATTRIBUTE, EGL_BAD_NATIVE_WINDOW, EGL_HEIGHT, EGL_WIDTH,
        GL_NO_ERROR, GL_TEXTURE_2D,
    };

    #[test]
    fn null_window_never_creates_a_pbuffer_or_replaces_the_current_surface() {
        let _guard = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        let state = || {
            SURFACES.with(|s| {
                let s = s.borrow();
                (s.images.len(), s.active, s.draw, s.read, s.next)
            })
        };
        let before = state();
        for profile in [
            GlesDriver::Companion,
            GlesDriver::GoForce5500,
            GlesDriver::Generic,
            GlesDriver::Gizmondo,
        ] {
            set_driver(profile);
            let error = if profile.has_measured_limits() {
                EGL_BAD_ALLOC
            } else {
                EGL_BAD_NATIVE_WINDOW
            };
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    egl_create_window_surface,
                    &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, 0]
                ),
                EGL_NO_SURFACE
            );
            assert_eq!(call(&mut cpu, &mut k, egl_get_error, &[]), error);
            if profile.has_measured_limits() {
                for (attrs, expected) in [
                    (vec![(EGL_WIDTH, 64), (EGL_HEIGHT, 32)], EGL_BAD_ALLOC),
                    (vec![(EGL_DEPTH_SIZE, 16)], EGL_BAD_ATTRIBUTE),
                ] {
                    write_egl_attributes(&mut cpu, &attrs);
                    assert_eq!(
                        call(
                            &mut cpu,
                            &mut k,
                            egl_create_window_surface,
                            &[DISPLAY_HANDLE, CONFIG_HANDLE, 0, SCRATCH]
                        ),
                        EGL_NO_SURFACE
                    );
                    assert_eq!(call(&mut cpu, &mut k, egl_get_error, &[]), expected);
                }
            }
            assert_eq!(state(), before);
        }
        reset_for_session();
    }

    #[test]
    fn goforce_procedures_follow_the_selected_driver_and_export_table() {
        let _guard = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        let module = pocket_kernel::GLES_CM_MODULE_HANDLE;
        let mut procs = std::collections::HashSet::new();
        for &(entries, _) in GROUPS {
            for &(name, _) in entries {
                assert!(procs.insert(name));
                k.dynamic_exports
                    .entry(module)
                    .or_default()
                    .insert(name.into(), 0x70001000);
            }
        }
        for (profile, split) in [
            (GlesDriver::GoForce5500, true),
            (GlesDriver::GoForce5500, false),
            (GlesDriver::Companion, false),
            (GlesDriver::Gizmondo, false),
            (GlesDriver::Generic, false),
        ] {
            set_driver(profile);
            k.gles_local_ordinals.clear();
            if split {
                k.gles_local_ordinals.insert(
                    "libgles_cm.dll".into(),
                    [(1, "glEGLImageTargetTexture2DOES".into())].into(),
                );
            }
            for &name in &procs {
                let allowed = if name.contains("AttribNV") {
                    profile != GlesDriver::Generic
                } else if name.ends_with("NV") || name.ends_with("OES") {
                    profile == GlesDriver::GoForce5500
                } else {
                    split || profile == GlesDriver::Companion
                };
                cpu.write_mem(SCRATCH, format!("{name}\0").as_bytes())
                    .unwrap();
                assert_eq!(
                    call(&mut cpu, &mut k, egl_get_proc_address, &[SCRATCH]),
                    if allowed { 0x70001000 } else { 0 },
                    "{name} / {profile:?} / split={split}"
                );
            }
        }
        reset_for_session();
    }

    #[test]
    fn buffer_aliases_share_storage_and_reject_wrapped_destinations() {
        let _guard = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        with_ctx(|c| {
            c.bind_buffer(GL_ELEMENT_ARRAY_BUFFER, 5);
            c.buffer_data(
                GL_ELEMENT_ARRAY_BUFFER,
                4,
                Some(&[1, 2, 3, 4]),
                pocket_gles::GL_STATIC_DRAW,
            );
        });
        for (profile, name) in [
            (GlesDriver::Companion, "glGetBufferSubData"),
            (GlesDriver::GoForce5500, "glGetBufferSubDataOES"),
        ] {
            set_driver(profile);
            let proc = lookup(name).unwrap().0;
            cpu.write_mem(SCRATCH, &[0x55; 4]).unwrap();
            call(
                &mut cpu,
                &mut k,
                proc,
                &[GL_ELEMENT_ARRAY_BUFFER, 1, 2, SCRATCH],
            );
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 0x55550302);
            for ptr in [0, u32::MAX] {
                call(
                    &mut cpu,
                    &mut k,
                    proc,
                    &[GL_ELEMENT_ARRAY_BUFFER, 0, 2, ptr],
                );
                assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_VALUE);
            }
        }
        reset_for_session();
    }

    #[test]
    fn goforce_buffer_mapping_never_exposes_a_pointer() {
        let _guard = guard();
        reset_for_test(16, 16);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        for (profile, split) in [
            (GlesDriver::Companion, false),
            (GlesDriver::GoForce5500, false),
            (GlesDriver::GoForce5500, true),
        ] {
            set_driver(profile);
            if split {
                k.gles_local_ordinals.insert(
                    "libgles_cm.dll".into(),
                    [(1, "glEGLImageTargetTexture2DOES".into())].into(),
                );
            }
            with_ctx(|c| c.bind_buffer(GL_ARRAY_BUFFER, 0));
            for (target, error) in [
                (GL_ARRAY_BUFFER, GL_INVALID_VALUE),
                (0xdead, GL_INVALID_ENUM),
            ] {
                assert_eq!(call(&mut cpu, &mut k, map_buffer, &[target, 0x88b9]), 0);
                assert_eq!(with_ctx(|c| c.take_error()), error);
            }
            with_ctx(|c| c.bind_buffer(GL_ARRAY_BUFFER, 7));
            assert_eq!(
                call(&mut cpu, &mut k, map_buffer, &[GL_ARRAY_BUFFER, 0x88b9]),
                0
            );
            assert_eq!(
                with_ctx(|c| c.take_error()),
                if split {
                    GL_INVALID_OPERATION
                } else {
                    GL_NO_ERROR
                }
            );
            for (pname, expected) in [(0x88bb, if split { 0x88b9 } else { 0x88ba }), (0x88bc, 0)] {
                call(
                    &mut cpu,
                    &mut k,
                    es11::get_buffer,
                    &[GL_ARRAY_BUFFER, pname, SCRATCH],
                );
                assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), expected);
            }
            cpu.write_mem(SCRATCH, &[0x55; 4]).unwrap();
            call(
                &mut cpu,
                &mut k,
                buffer_pointer,
                &[GL_ARRAY_BUFFER, 0x88bd, SCRATCH],
            );
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 0);
            assert_eq!(call(&mut cpu, &mut k, unmap_buffer, &[GL_ARRAY_BUFFER]), 0);
            assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_OPERATION);
        }
        reset_for_session();
    }

    #[test]
    fn sc15_residence_tracks_live_objects_and_preserves_output_on_success() {
        let _guard = guard();
        reset_for_test(16, 16);
        set_driver(GlesDriver::GoForce5500);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        let out = SCRATCH + 0x200;
        cpu.write_mem(out, &[0xa5; 4]).unwrap();
        cpu.write_mem(SCRATCH, &7u32.to_le_bytes().repeat(65))
            .unwrap();
        with_ctx(|c| {
            c.bind_texture(GL_TEXTURE_2D, 7);
            c.bind_buffer(GL_ARRAY_BUFFER, 7);
        });
        for f in [textures_resident as Handler, buffers_resident] {
            assert_eq!(call(&mut cpu, &mut k, f, &[0, 0, 0]), 1);
            assert_eq!(call(&mut cpu, &mut k, f, &[65, SCRATCH, out]), 1);
            assert_eq!(cpu.read_u32_le(out).unwrap(), 0xa5a5a5a5);
            assert_eq!(call(&mut cpu, &mut k, f, &[1, u32::MAX - 2, out]), 0);
            assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_VALUE);
        }
        with_ctx(|c| c.delete_textures(&[7]));
        assert_eq!(
            call(&mut cpu, &mut k, textures_resident, &[1, SCRATCH, out]),
            0
        );
        assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_VALUE);
        assert_eq!(
            call(&mut cpu, &mut k, buffers_resident, &[1, SCRATCH, out]),
            1
        );
        reset_for_session();
    }
}
