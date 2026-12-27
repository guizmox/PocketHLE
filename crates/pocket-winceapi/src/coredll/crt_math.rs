//! WinCE CRT math entry points.

use super::{read_f32, read_f64, ret_f32, ret_f64};
use crate::{CallCtx, WinCeDispatcher};
use pocket_kernel::{DispatchOutcome, KernelError};

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    // Double-precision and integer entry points.
    d.register_handler(dll, "sin", m_sin);
    d.register_handler(dll, "cos", m_cos);
    d.register_handler(dll, "tan", m_tan);
    d.register_handler(dll, "asin", m_asin);
    d.register_handler(dll, "acos", m_acos);
    d.register_handler(dll, "atan", m_atan);
    d.register_handler(dll, "sinh", m_sinh);
    d.register_handler(dll, "cosh", m_cosh);
    d.register_handler(dll, "tanh", m_tanh);
    d.register_handler(dll, "exp", m_exp);
    d.register_handler(dll, "log", m_log);
    d.register_handler(dll, "log10", m_log10);
    d.register_handler(dll, "sqrt", m_sqrt);
    d.register_handler(dll, "floor", m_floor);
    d.register_handler(dll, "floorf", m_floorf);
    d.register_handler(dll, "ceil", m_ceil);
    crate::crt_integer::register(d);
    d.register_handler(dll, "abs", m_abs_i32);
    d.register_handler(dll, "fabs", m_fabs);
    d.register_handler(dll, "_copysign", m_copysign);
    d.register_handler(dll, "_finite", m_finite);
    d.register_handler(dll, "atan2", m_atan2);
    d.register_handler(dll, "pow", m_pow);
    d.register_handler(dll, "fmod", m_fmod);
    d.register_handler(dll, "_hypot", m_hypot);
    d.register_handler(dll, "hypot", m_hypot);
    d.register_handler(dll, "ldexp", m_ldexp);
    d.register_handler(dll, "frexp", m_frexp);
    d.register_handler(dll, "modf", m_modf);

    // Single-precision entry points.
    d.register_handler(dll, "sinf", m_sinf);
    d.register_handler(dll, "cosf", m_cosf);
    d.register_handler(dll, "tanf", m_tanf);
    d.register_handler(dll, "asinf", m_asinf);
    d.register_handler(dll, "acosf", m_acosf);
    d.register_handler(dll, "atanf", m_atanf);
    d.register_handler(dll, "sinhf", m_sinhf);
    d.register_handler(dll, "coshf", m_coshf);
    d.register_handler(dll, "tanhf", m_tanhf);
    d.register_handler(dll, "expf", m_expf);
    d.register_handler(dll, "logf", m_logf);
    d.register_handler(dll, "log10f", m_log10f);
    d.register_handler(dll, "sqrtf", m_sqrtf);
    d.register_handler(dll, "ceilf", m_ceilf);
    d.register_handler(dll, "fabsf", m_fabsf);
    d.register_handler(dll, "atan2f", m_atan2f);
    d.register_handler(dll, "powf", m_powf);
    d.register_handler(dll, "fmodf", m_fmodf);
    d.register_handler(dll, "hypotf", m_hypotf);
    d.register_handler(dll, "_hypotf", m_hypotf);
    d.register_handler(dll, "ldexpf", m_ldexpf);
    d.register_handler(dll, "frexpf", m_frexpf);
    d.register_handler(dll, "modff", m_modff);
}

// ---------- libm (soft-float, double-precision) ----------
//
// MS C compiler for ARM PocketPC emits these as imports against
// `coredll.dll` (they live there alongside the CRT). The default
// stub returning `r0=0` makes every `sin`/`cos`/`sqrt` evaluate to
// `+0.0`, which kills any game that does any trigonometry —
// e.g. Zuma's path / Asphalt 2's camera / Bejeweled gem swap
// animation. We implement them in real f64 arithmetic on the host
// and pack the result back into r0:r1.

fn libm_unary_d<F: FnOnce(f64) -> f64>(
    ctx: &mut CallCtx<'_>,
    f: F,
) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(f(read_f64(ctx, 0)?)))
}

fn libm_binary_d<F: FnOnce(f64, f64) -> f64>(
    ctx: &mut CallCtx<'_>,
    f: F,
) -> Result<DispatchOutcome, KernelError> {
    let a = read_f64(ctx, 0)?;
    let b = read_f64(ctx, 2)?;
    Ok(ret_f64(f(a, b)))
}

/// The `f`-suffixed libm entry points. These are *not* the double
/// functions with a narrower name: a single-precision argument occupies
/// one core register under soft-float AAPCS, so `sqrtf` takes its
/// argument in r0 alone where `sqrt` takes r0:r1. Reading a float as
/// half of a double yields a denormal near zero, so the two families
/// have to stay separate.
fn libm_unary_s<F: FnOnce(f32) -> f32>(
    ctx: &mut CallCtx<'_>,
    f: F,
) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(f(read_f32(ctx, 0)?)))
}

fn libm_binary_s<F: FnOnce(f32, f32) -> f32>(
    ctx: &mut CallCtx<'_>,
    f: F,
) -> Result<DispatchOutcome, KernelError> {
    let a = read_f32(ctx, 0)?;
    let b = read_f32(ctx, 1)?;
    Ok(ret_f32(f(a, b)))
}

fn transcendental(
    ctx: &mut CallCtx<'_>,
    f: fn(f64) -> f64,
) -> Result<DispatchOutcome, KernelError> {
    let result = libm_unary_d(ctx, f)?;
    ctx.cpu
        .account_math(pocket_cpu::RuntimeMath::Transcendental);
    Ok(result)
}

fn m_sin(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::sin)
}
fn m_cos(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::cos)
}
fn m_tan(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::tan)
}
fn m_asin(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::asin)
}
fn m_acos(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::acos)
}
fn m_atan(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::atan)
}
fn m_sinh(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::sinh)
}
fn m_cosh(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::cosh)
}
fn m_tanh(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::tanh)
}
fn m_exp(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::exp)
}
fn m_log(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::ln)
}
fn m_log10(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    transcendental(c, f64::log10)
}
fn m_sqrt(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_d(c, f64::sqrt)
}
fn m_floor(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_d(c, f64::floor)
}

fn m_floorf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_f32(c, 0)?.floor()))
}
fn m_ceil(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_d(c, f64::ceil)
}
fn m_abs_i32(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let value = c.arg_u32(0)? as i32;
    Ok(DispatchOutcome::ReturnedR0(value.unsigned_abs()))
}

fn m_fabs(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_d(c, f64::abs)
}

fn m_finite(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        read_f64(ctx, 0)?.is_finite(),
    )))
}

fn m_copysign(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_d(c, f64::copysign)
}

fn m_atan2(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = libm_binary_d(c, f64::atan2)?;
    c.cpu.account_math(pocket_cpu::RuntimeMath::Transcendental);
    Ok(result)
}
fn m_pow(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = libm_binary_d(c, f64::powf)?;
    c.cpu.account_math(pocket_cpu::RuntimeMath::Transcendental);
    Ok(result)
}
fn m_fmod(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_d(c, |a, b| a % b)
}
fn m_hypot(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_d(c, f64::hypot)
}

/// `double ldexp(double x, int exp)` — only the second argument is
/// integer-typed, so x is in r0:r1 and the exponent in r2.
fn m_ldexp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f64(ctx, 0)?;
    let e = ctx.arg_u32(2)? as i32;
    Ok(ret_f64(x * 2.0_f64.powi(e)))
}

/// `double frexp(double x, int *eptr)` — split into mantissa &
/// binary exponent.
fn m_frexp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f64(ctx, 0)?;
    let eptr = ctx.arg_u32(2)?;
    let (mantissa, exp) = if x == 0.0 {
        (0.0, 0i32)
    } else {
        let bits = x.to_bits();
        let raw_exp = ((bits >> 52) & 0x7FF) as i32;
        let e = raw_exp - 1022;
        let m = f64::from_bits((bits & !(0x7FFu64 << 52)) | (1022u64 << 52));
        (m, e)
    };
    if eptr != 0 {
        ctx.cpu.write_mem(eptr, &exp.to_le_bytes())?;
    }
    Ok(ret_f64(mantissa))
}

/// `double modf(double x, double *iptr)` — split into integral and
/// fractional parts.
fn m_modf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f64(ctx, 0)?;
    let iptr = ctx.arg_u32(2)?;
    let int_part = x.trunc();
    let frac_part = x - int_part;
    if iptr != 0 {
        ctx.cpu.write_mem(iptr, &int_part.to_le_bytes())?;
    }
    Ok(ret_f64(frac_part))
}

// ---------- single-precision libm ----------
//
// X-Forge titles work in `float` throughout, so these — `sqrtf` above
// all — are the hot path, not the double versions. Sticky Balls calls
// `sqrtf` roughly 160 times a frame to normalise vectors; answering
// those with the unimplemented-import stub's zero collapses every
// direction it computes.

fn m_sinf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::sin)
}
fn m_cosf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::cos)
}
fn m_tanf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::tan)
}
fn m_asinf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::asin)
}
fn m_acosf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::acos)
}
fn m_atanf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::atan)
}
fn m_sinhf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::sinh)
}
fn m_coshf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::cosh)
}
fn m_tanhf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::tanh)
}
fn m_expf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::exp)
}
fn m_logf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::ln)
}
fn m_log10f(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::log10)
}
fn m_sqrtf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = libm_unary_s(c, f32::sqrt)?;
    c.cpu
        .account_math(pocket_cpu::RuntimeMath::SingleSquareRoot);
    Ok(result)
}
fn m_ceilf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::ceil)
}
fn m_fabsf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_unary_s(c, f32::abs)
}
fn m_atan2f(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_s(c, f32::atan2)
}
fn m_powf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_s(c, f32::powf)
}
fn m_fmodf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_s(c, |a, b| a % b)
}
fn m_hypotf(c: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    libm_binary_s(c, f32::hypot)
}

/// `float ldexpf(float x, int exp)` — x in r0, exponent in r1.
fn m_ldexpf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f32(ctx, 0)?;
    let e = ctx.arg_u32(1)? as i32;
    Ok(ret_f32(x * 2.0_f32.powi(e)))
}

/// `float frexpf(float x, int *eptr)`.
fn m_frexpf(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f32(ctx, 0)?;
    let eptr = ctx.arg_u32(1)?;
    let (mantissa, exp) = if x == 0.0 || !x.is_finite() {
        (x, 0i32)
    } else {
        let bits = x.to_bits();
        let raw_exp = ((bits >> 23) & 0xFF) as i32;
        let e = raw_exp - 126;
        let m = f32::from_bits((bits & !(0xFFu32 << 23)) | (126u32 << 23));
        (m, e)
    };
    if eptr != 0 {
        ctx.cpu.write_mem(eptr, &exp.to_le_bytes())?;
    }
    Ok(ret_f32(mantissa))
}

/// `float modff(float x, float *iptr)`.
fn m_modff(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let x = read_f32(ctx, 0)?;
    let iptr = ctx.arg_u32(1)?;
    let int_part = x.trunc();
    if iptr != 0 {
        ctx.cpu.write_mem(iptr, &int_part.to_le_bytes())?;
    }
    Ok(ret_f32(x - int_part))
}
