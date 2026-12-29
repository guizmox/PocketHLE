//! GoForce AR10/AR11 subset for host GPU rendering and software comparison.

use super::{with_ctx, VOID};
use crate::{CallCtx, DispatchOutcome, KernelError, WinCeDispatcher};
use pocket_gles::{
    combiner_program::Program, GL_INVALID_ENUM, GL_INVALID_OPERATION, GL_INVALID_VALUE,
};

pub(super) const TARGET: u32 = 0x890a;
const BINARY_FORMAT: u32 = 0x890b;
const AR10: u32 = u32::from_le_bytes(*b"AR10");
const AR11: u32 = u32::from_le_bytes(*b"AR11");

fn formats() -> &'static [u32] {
    if super::driver().supports_ar11() {
        &[AR10, AR11]
    } else {
        &[AR10]
    }
}

fn valid_range(ptr: u32, len: u32) -> bool {
    ptr != 0 && ptr.checked_add(len.saturating_sub(1)).is_some()
}

pub(super) fn enabled() -> bool {
    with_ctx(|c| c.driver.supports_combiners() && (!c.gpu_active() || c.gpu_supports_combiner()))
}

fn error(code: u32) -> DispatchOutcome {
    with_ctx(|c| c.set_error(code));
    VOID
}

pub(super) fn set_enabled(on: bool) {
    with_ctx(|c| c.combiner_programs.set_enabled(on));
}

fn generate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    let count = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    if count > 4096 || !valid_range(out, count * 4) {
        return Ok(error(GL_INVALID_VALUE));
    }
    if count == 0 {
        return Ok(VOID);
    }
    // Validate the entire array before modifying the shared namespace.
    ctx.cpu.prepare_guest_write(out, count * 4)?;
    for index in 0..count {
        let Some(name) = with_ctx(|c| c.combiner_programs.generate()) else {
            return Ok(error(pocket_gles::GL_OUT_OF_MEMORY));
        };
        ctx.cpu.write_mem(out + index * 4, &name.to_le_bytes())?;
    }
    Ok(VOID)
}

fn delete(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    let count = ctx.arg_u32(0)?;
    let pointer = ctx.arg_u32(1)?;
    if count > 4096 || !valid_range(pointer, count * 4) {
        return Ok(error(GL_INVALID_VALUE));
    }
    if count == 0 {
        return Ok(VOID);
    }
    ctx.cpu
        .check_guest_access(pointer, count * 4, pocket_cpu::Prot::READ)?;
    let names = ctx.cpu.read_mem(pointer, count * 4)?;
    with_ctx(|c| {
        for name in names.as_chunks::<4>().0 {
            c.combiner_programs.delete(u32::from_le_bytes(*name));
        }
    });
    Ok(VOID)
}

fn bind(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    if ctx.arg_u32(0)? != TARGET {
        return Ok(error(GL_INVALID_ENUM));
    }
    let name = ctx.arg_u32(1)?;
    if !with_ctx(|c| c.combiner_programs.bind(name)) {
        return Ok(error(pocket_gles::GL_OUT_OF_MEMORY));
    }
    Ok(VOID)
}

fn load(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    if ctx.arg_u32(0)? != TARGET || ctx.arg_u32(1)? != BINARY_FORMAT {
        return Ok(error(GL_INVALID_ENUM));
    }
    let length = ctx.arg_u32(2)?;
    let pointer = ctx.arg_u32(3)?;
    if !(5..=4096).contains(&length) || !valid_range(pointer, length) {
        return Ok(error(GL_INVALID_VALUE));
    }
    ctx.cpu
        .check_guest_access(pointer, length, pocket_cpu::Prot::READ)?;
    let bytes = ctx.cpu.read_mem(pointer, length)?;
    let decoded = match Program::decode(&bytes) {
        Ok(program) => program,
        Err(_) => return Ok(error(GL_INVALID_OPERATION)),
    };
    let program = match decoded.compile_basic() {
        Ok(program) => program,
        Err(_) => return Ok(error(GL_INVALID_OPERATION)),
    };
    if !program.supports_driver(super::driver()) {
        return Ok(error(GL_INVALID_OPERATION));
    }
    if with_ctx(|c| {
        let capacity = c.nv_texture_coordinate_capacity();
        c.combiner_programs.load_bound(program, capacity)
    })
    .is_err()
    {
        return Ok(error(GL_INVALID_OPERATION));
    }
    Ok(VOID)
}

fn query(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    if ctx.arg_u32(0)? != TARGET {
        return Ok(error(GL_INVALID_ENUM));
    }
    let pointer = ctx.arg_u32(2)?;
    let supported = formats();
    let values: &[u32] = match ctx.arg_u32(1)? {
        0x890c => &[supported.len() as u32],
        0x890d => supported,
        0x88b5 => &[4],
        _ => return Ok(error(GL_INVALID_ENUM)),
    };
    let bytes = values.len() as u32 * 4;
    if !valid_range(pointer, bytes) {
        return Ok(error(GL_INVALID_VALUE));
    }
    ctx.cpu.prepare_guest_write(pointer, bytes)?;
    for (index, value) in values.iter().enumerate() {
        ctx.cpu
            .write_mem(pointer + index as u32 * 4, &value.to_le_bytes())?;
    }
    Ok(VOID)
}

fn parameter(ctx: &mut CallCtx<'_>, float: bool) -> Result<DispatchOutcome, KernelError> {
    if !enabled() {
        return Ok(error(GL_INVALID_OPERATION));
    }
    if ctx.arg_u32(0)? != TARGET {
        return Ok(error(GL_INVALID_ENUM));
    }
    let index = ctx.arg_u32(1)? as usize;
    let mut values = [0; 4];
    for (index, value) in values.iter_mut().enumerate() {
        let raw = ctx.arg_u32(2 + index as u8)?;
        *value = if float {
            (f32::from_bits(raw) * 65536.0).round() as i32
        } else {
            raw as i32
        };
    }
    if !with_ctx(|c| c.combiner_programs.set_constant(index, values)) {
        return Ok(error(GL_INVALID_VALUE));
    }
    Ok(VOID)
}

fn parameter_x(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    parameter(ctx, false)
}

fn parameter_f(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    parameter(ctx, true)
}

const ENTRY_POINTS: &[(&str, crate::Handler)] = &[
    ("glGenProgramsNV", generate),
    ("glDeleteProgramsNV", delete),
    ("glBindProgramNV", bind),
    ("glProgramStringNV", load),
    ("glGetProgramivNV", query),
    ("glProgramEnvParameter4xNV", parameter_x),
    ("glProgramEnvParameter4fNV", parameter_f),
];

pub(crate) fn is_entry_point(name: &str) -> bool {
    ENTRY_POINTS.iter().any(|(entry, _)| *entry == name)
}

pub(super) fn register(d: &mut WinCeDispatcher) {
    for &(name, handler) in ENTRY_POINTS {
        d.register_handler("libgles_cm.dll", name, handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_survives_context_creation_and_client_reset() {
        for driver in [
            GlesDriver::Generic,
            GlesDriver::Gizmondo,
            GlesDriver::Companion,
            GlesDriver::GoForce5500,
        ] {
            gles::reset_for_session();
            gles::set_driver(driver);
            with_ctx(|c| {
                assert_eq!(c.new_egl_context().driver, driver);
                c.reset_client_state();
                assert_eq!(c.driver, driver);
                c.set_egl_gpu_policy(true);
                assert!(!c.gpu_active());
            });
            assert_eq!(enabled(), driver.supports_combiners());
        }
        gles::reset_for_session();
        assert!(!enabled());
    }

    use super::super::GlesDriver;
    use crate::{
        gles::{
            self,
            tests::{call, fresh_cpu, SCRATCH},
        },
        gx::tests::fresh_kernel,
    };
    use pocket_cpu::Cpu;

    fn setup() {
        gles::reset_for_session();
        gles::set_driver(GlesDriver::Gizmondo);
    }

    #[test]
    fn sc10_reports_only_ar10_without_overwriting_the_next_word() {
        setup();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let sentinel = 0x1234_5678u32;
        for (sc15, count) in [(false, 1), (true, 2)] {
            gles::set_driver(if sc15 {
                GlesDriver::GoForce5500
            } else {
                GlesDriver::Gizmondo
            });
            for (pname, expected) in [(0x890c, count), (0x88b5, 4)] {
                call(&mut cpu, &mut kernel, query, &[TARGET, pname, SCRATCH]);
                assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), expected);
            }
            cpu.write_mem(SCRATCH + 4, &sentinel.to_le_bytes()).unwrap();
            call(&mut cpu, &mut kernel, query, &[TARGET, 0x890d, SCRATCH]);
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), AR10);
            assert_eq!(
                cpu.read_u32_le(SCRATCH + 4).unwrap(),
                if sc15 { AR11 } else { sentinel }
            );
            assert_eq!(with_ctx(|c| c.take_error()), 0);
        }
        gles::reset_for_session();
    }

    #[test]
    fn companion_rgb_arrays_do_not_relax_generic_or_sc15_validation() {
        setup();
        gles::set_driver(GlesDriver::Generic);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (driver, expected) in [
            (GlesDriver::Generic, GL_INVALID_VALUE),
            (GlesDriver::Companion, 0),
            (GlesDriver::GoForce5500, GL_INVALID_VALUE),
        ] {
            gles::set_driver(driver);
            call(
                &mut cpu,
                &mut kernel,
                gles::gl_color_pointer,
                &[3, pocket_gles::GL_FLOAT, 20, SCRATCH],
            );
            assert_eq!(with_ctx(|c| c.take_error()), expected);
        }
        gles::reset_for_session();
    }

    #[test]
    fn enable_state_is_independent_of_binding_and_upload() {
        setup();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (handler, value) in [
            (gles::gl_enable as crate::Handler, 1),
            (gles::gl_disable, 0),
        ] {
            call(&mut cpu, &mut kernel, handler, &[TARGET]);
            assert_eq!(
                call(&mut cpu, &mut kernel, gles::es11::is_enabled, &[TARGET]),
                value
            );
            call(
                &mut cpu,
                &mut kernel,
                gles::gl_get_integerv,
                &[TARGET, SCRATCH],
            );
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), value);
            assert_eq!(with_ctx(|c| c.take_error()), 0);
        }
        gles::reset_for_session();
    }

    #[test]
    fn binding_an_unused_name_reserves_it_without_generation() {
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for driver in [GlesDriver::Companion, GlesDriver::GoForce5500] {
            gles::reset_for_session();
            gles::set_driver(driver);
            call(&mut cpu, &mut kernel, bind, &[TARGET, 1]);
            assert_eq!(with_ctx(|c| c.take_error()), 0);
            call(&mut cpu, &mut kernel, generate, &[1, SCRATCH]);
            assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 2);
            assert_eq!(with_ctx(|c| c.take_error()), 0);
        }
        gles::reset_for_session();
    }

    #[test]
    fn upload_and_failed_replacement_preserve_the_program_and_constants() {
        setup();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        call(&mut cpu, &mut kernel, generate, &[1, SCRATCH]);
        let name = cpu.read_u32_le(SCRATCH).unwrap();
        assert_ne!(name, 0);
        call(&mut cpu, &mut kernel, bind, &[TARGET, name]);
        set_enabled(true);
        // T0 * primary, using the first coordinate set.
        let mut program =
            *b"AR10\x01\x70\x06\0\0\x83\xc3\xcc\x70\x80\0\0\0\0\xa4\xe4\0\x88\x08\x5c\x5b\x29";
        let upload = [TARGET, BINARY_FORMAT, program.len() as u32, SCRATCH + 4];
        cpu.write_mem(SCRATCH + 4, &program).unwrap();
        call(&mut cpu, &mut kernel, load, &upload);
        assert_eq!(with_ctx(|c| c.take_error()), 0);
        let id = with_ctx(|c| c.combiner_programs.active().unwrap() as *const _);
        for version in [b'1', b'9'] {
            program[3] = version;
            cpu.write_mem(SCRATCH + 4, &program).unwrap();
            call(&mut cpu, &mut kernel, load, &upload);
            assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_OPERATION);
            assert_eq!(
                with_ctx(|c| c.combiner_programs.active().unwrap() as *const _),
                id
            );
        }
        let rgba = [0.25f32, -0.5, 1., 0.75];
        call(
            &mut cpu,
            &mut kernel,
            parameter_f,
            &[
                TARGET,
                0,
                rgba[0].to_bits(),
                rgba[1].to_bits(),
                rgba[2].to_bits(),
                rgba[3].to_bits(),
            ],
        );
        call(
            &mut cpu,
            &mut kernel,
            parameter_x,
            &[TARGET, 1, 16384, (-32768i32) as u32, 65536, 49152],
        );
        let constants = with_ctx(|c| c.combiner_programs.constants());
        assert_eq!(&constants[..2], &[rgba, rgba]);
        call(&mut cpu, &mut kernel, delete, &[1, SCRATCH]);
        assert!(with_ctx(|c| c.combiner_programs.active().is_none()));
        call(&mut cpu, &mut kernel, bind, &[TARGET, name]);
        assert_eq!(with_ctx(|c| c.take_error()), 0);
        assert!(with_ctx(|c| c.combiner_programs.active().is_none()));
        gles::reset_for_session();
    }

    #[test]
    fn nv_name_arrays_crossing_unmapped_memory_are_atomic() {
        gles::reset_for_session();
        gles::set_driver(GlesDriver::Gizmondo);
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        let end = SCRATCH + 0x3ffc;
        let t = gles::tests::thunk();
        use pocket_cpu::regs::ArmReg;
        for (handler, deleting) in [(generate as crate::Handler, false), (delete, true)] {
            if deleting {
                assert_eq!(with_ctx(|c| c.combiner_programs.generate()), Some(1));
                // An implicit name can be detected through the next generation.
                assert!(with_ctx(|c| c.combiner_programs.bind(2)));
                cpu.write_mem(end, &2u32.to_le_bytes()).unwrap();
            }
            cpu.write_reg(ArmReg::R0, 2).unwrap();
            cpu.write_reg(ArmReg::R1, end).unwrap();
            assert!(handler(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &t
            })
            .is_err());
        }
        assert_eq!(with_ctx(|c| c.combiner_programs.generate()), Some(3));
        gles::reset_for_session();
    }

    #[test]
    fn invalid_ranges_do_not_allocate_or_delete_names() {
        setup();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for address in [0, u32::MAX - 3] {
            call(&mut cpu, &mut kernel, generate, &[2, address]);
            assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_VALUE);
        }
        call(&mut cpu, &mut kernel, generate, &[1, SCRATCH]);
        assert_eq!(cpu.read_u32_le(SCRATCH).unwrap(), 1);
        assert!(with_ctx(|c| c.combiner_programs.bind(2)));
        call(&mut cpu, &mut kernel, delete, &[2, u32::MAX - 3]);
        assert_eq!(with_ctx(|c| c.take_error()), GL_INVALID_VALUE);
        assert_eq!(with_ctx(|c| c.combiner_programs.generate()), Some(3));
        gles::reset_for_session();
    }
    #[test]
    fn all_seven_egl_procedures_require_the_same_gate_as_extensions() {
        setup();
        let mut cpu = fresh_cpu();
        let mut kernel = fresh_kernel();
        for (i, &(name, _)) in ENTRY_POINTS.iter().enumerate() {
            let address = 0x7000_0000 + i as u32 * 4;
            kernel
                .dynamic_exports
                .entry(pocket_kernel::GLES_CM_MODULE_HANDLE)
                .or_default()
                .insert(name.into(), address);
            cpu.write_mem(SCRATCH, format!("{name}\0").as_bytes())
                .unwrap();
            for driver in [
                GlesDriver::Generic,
                GlesDriver::Gizmondo,
                GlesDriver::Companion,
                GlesDriver::GoForce5500,
            ] {
                gles::set_driver(driver);
                let advertised = gles::extensions()
                    .split_whitespace()
                    .any(|s| s == "GL_NV_combiner_program");
                assert_eq!(advertised, driver != GlesDriver::Generic);
                assert_eq!(
                    call(
                        &mut cpu,
                        &mut kernel,
                        gles::egl_get_proc_address,
                        &[SCRATCH]
                    ),
                    if advertised { address } else { 0 }
                );
            }
        }
        gles::reset_for_session();
    }
}
