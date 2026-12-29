//! WinCE NVIDIA extensions sharing the fixed-function context.
use super::*;

pub(super) const ATTRIB_PROCS: &[(&str, crate::Handler)] = &[
    ("glPushAttribNV", |ctx| {
        let mask = ctx.arg_u32(0)?;
        with_ctx(|c| c.push_attrib(mask));
        Ok(VOID)
    }),
    ("glPopAttribNV", |_| {
        with_ctx(Context::pop_attrib);
        Ok(VOID)
    }),
    ("glPushClientAttribNV", |ctx| {
        let mask = ctx.arg_u32(0)?;
        with_ctx(|c| c.push_client_attrib(mask));
        Ok(VOID)
    }),
    ("glPopClientAttribNV", |_| {
        with_ctx(Context::pop_client_attrib);
        Ok(VOID)
    }),
];

#[derive(Clone, Copy)]
enum Scalar {
    Short,
    Int,
    Float,
    Fixed,
}

pub(super) const DRAW_PROCS: &[(&str, crate::Handler)] = &[
    ("glDrawTexsOES", |c| draw(c, Scalar::Short, false)),
    ("glDrawTexiOES", |c| draw(c, Scalar::Int, false)),
    ("glDrawTexfOES", |c| draw(c, Scalar::Float, false)),
    ("glDrawTexxOES", |c| draw(c, Scalar::Fixed, false)),
    ("glDrawTexsvOES", |c| draw(c, Scalar::Short, true)),
    ("glDrawTexivOES", |c| draw(c, Scalar::Int, true)),
    ("glDrawTexfvOES", |c| draw(c, Scalar::Float, true)),
    ("glDrawTexxvOES", |c| draw(c, Scalar::Fixed, true)),
];

fn draw(ctx: &mut CallCtx<'_>, kind: Scalar, vector: bool) -> Result<DispatchOutcome, KernelError> {
    let mut args = [0.; 5];
    let mut data = [0; 20];
    let short = matches!(kind, Scalar::Short);
    if vector {
        let ptr = ctx.arg_u32(0)?;
        let len = if short { 10 } else { 20 };
        ctx.cpu.read_mem_into(ptr, &mut data[..len])?;
    }
    for (i, arg) in args.iter_mut().enumerate() {
        let word = if !vector {
            ctx.arg_u32(i as u8)?
        } else if short {
            u16::from_le_bytes(data.as_chunks::<2>().0[i]) as u32
        } else {
            u32::from_le_bytes(data.as_chunks::<4>().0[i])
        };
        *arg = match kind {
            Scalar::Short => word as i16 as f32,
            Scalar::Int => word as i32 as f32,
            Scalar::Float => f32::from_bits(word),
            Scalar::Fixed => word_to_f32(word),
        };
    }
    with_ctx(|c| c.draw_texture(args));
    Ok(VOID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gles::tests::{call, fresh_cpu, guard, SCRATCH},
        gx::tests::fresh_kernel,
    };
    use pocket_cpu::Cpu;
    use pocket_gles::*;

    #[test]
    fn draw_texture_scalar_and_vector_forms_agree() {
        let _guard = guard();
        reset_for_test(4, 4);
        set_driver(GlesDriver::GoForce5500);
        let mut cpu = fresh_cpu();
        let mut k = fresh_kernel();
        let crop = [2i32, 1, -2, 1];
        for (i, v) in crop.iter().enumerate() {
            cpu.write_mem(SCRATCH + 4 * i as u32, &v.to_le_bytes())
                .unwrap();
        }
        call(
            &mut cpu,
            &mut k,
            es11::tex_iv,
            &[GL_TEXTURE_2D, GL_TEXTURE_CROP_RECT_OES, SCRATCH],
        );
        call(
            &mut cpu,
            &mut k,
            es11::get_tex_i,
            &[GL_TEXTURE_2D, GL_TEXTURE_CROP_RECT_OES, SCRATCH + 16],
        );
        assert_eq!(
            cpu.read_mem(SCRATCH, 16).unwrap(),
            cpu.read_mem(SCRATCH + 16, 16).unwrap()
        );
        for &(name, handler) in DRAW_PROCS {
            let args = [-1i32, 0, 0, 3, 4].map(|v| match name.as_bytes()[9] {
                b'x' => (v << 16) as u32,
                b'f' => (v as f32).to_bits(),
                _ => v as u32,
            });
            with_ctx(|c| {
                c.target.color.fill(0);
                c.current_color = [1.; 4];
            });
            if name.ends_with("vOES") {
                let len = if name.contains("svOES") { 2 } else { 4 };
                for (i, v) in args.iter().enumerate() {
                    cpu.write_mem(SCRATCH + (len * i) as u32, &v.to_le_bytes()[..len])
                        .unwrap();
                }
                call(&mut cpu, &mut k, handler, &[SCRATCH]);
            } else {
                call(&mut cpu, &mut k, handler, &args);
            }
            assert_eq!(with_ctx(|c| c.take_error()), GL_NO_ERROR, "{name}");
            assert_eq!(
                with_ctx(|c| c
                    .target
                    .color
                    .chunks_exact(4)
                    .filter(|p| p[0] == 255)
                    .count()),
                8,
                "{name}"
            );
        }
        reset_for_session();
    }

    #[test]
    fn sc15_driver_limits_separate_fixed_stages_images_and_coordinates() {
        let _guard = guard();
        reset_for_test(4, 4);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (profile, limit) in [
            (GlesDriver::Companion, 256),
            (GlesDriver::GoForce5500, 1024),
        ] {
            set_driver(profile);
            let sc15 = profile.supports_ar11();
            for (pname, value) in [
                (GL_MAX_TEXTURE_SIZE, limit),
                (GL_MAX_MODELVIEW_STACK_DEPTH, 32),
                (GL_MAX_PROJECTION_STACK_DEPTH, 10),
                (GL_MAX_TEXTURE_STACK_DEPTH, 2),
                (0x8871, if sc15 { 8 } else { 4 }),
                (0x8872, if sc15 { 5 } else { 4 }),
                (GL_MAX_TEXTURE_UNITS, 4),
                (0x80e8, 4096),
                (0x80e9, 4096),
            ] {
                call(&mut cpu, &mut kernel, gl_get_integerv, &[pname, SCRATCH]);
                assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), value);
            }
            call(
                &mut cpu,
                &mut kernel,
                gl_get_floatv,
                &[GL_MAX_TEXTURE_LOD_BIAS_EXT, SCRATCH],
            );
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 7.9375f32.to_bits());
            assert!(!compressed_formats().any(|f| f == GL_COMPRESSED_RGBA_S3TC_DXT1_EXT));
        }
        kernel
            .gles_local_ordinals
            .entry("libgles_cm.dll".into())
            .or_default()
            .insert(1, "glEGLImageTargetTexture2DOES".into());
        call(
            &mut cpu,
            &mut kernel,
            gl_get_integerv,
            &[GL_MAX_TEXTURE_UNITS, SCRATCH],
        );
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 2);
        reset_for_session();
    }
}
