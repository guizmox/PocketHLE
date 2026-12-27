//! Guest compiler ABI helpers for exceptions, numeric operations and floating point.

use super::*;

// ---------- C++ EH vector iterators (`??_L` / `??_M`) ----------
//
// MSVC emits these helpers — and only links them in by importing them
// from `coredll.dll` — for any code that constructs or destructs an
// array of objects with non-trivial ctors / dtors. The undecorated
// prototypes (taken straight from the WM5 SDK's `Armv4i\coredll.lib`):
//
// ```c
// // ??_L  ordinal 1576
// void __cdecl `vector constructor iterator'(
//     void *  pBegin,
//     UINT    cbElement,
//     int     nElements,
//     void   (__cdecl *pCtor)(void *),
//     void   (__cdecl *pCleanupCtor)(void *));
//
// // ??_M  ordinal 1578
// void __cdecl `vector destructor iterator'(
//     void *  pBegin,
//     UINT    cbElement,
//     int     nElements,
//     void   (__cdecl *pDtor)(void *));
// ```
//
// On real coredll the body is just a plain `for (i = 0; i < N; ++i)
// pCtor(pBegin + i * cbElement);` (and the symmetric reverse loop for
// the destructor variant). We can't run that loop directly from Rust
// because the per-element function pointer lives in *guest* code, so
// we drive the loop one element per `JumpTo` round-trip: the handler
// stashes `(p_begin, cb_element, n_elements, p_func, i, saved_lr)` in
// `KernelState::vector_iter_stack`, sets `R0 = element pointer`,
// `LR = ??_L thunk_va`, and trampolines into `pCtor`. When `pCtor`
// returns it `bx lr`s back to our thunk, the dispatcher fires us
// again, and we either advance `i` for the next element or — once
// every element has been processed — restore `LR` to the iterator's
// own caller and return.
pub(super) fn vector_ctor_iterator(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    drive_vector_iter(ctx, /*is_dtor=*/ false)
}

pub(super) fn vector_dtor_iterator(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    drive_vector_iter(ctx, /*is_dtor=*/ true)
}

fn drive_vector_iter(ctx: &mut CallCtx<'_>, is_dtor: bool) -> Result<DispatchOutcome, KernelError> {
    let thunk_va = ctx.thunk.thunk_va;
    let sp_now = ctx.cpu.read_reg(ArmReg::Sp)?;

    // Iterations whose callback can no longer return — the guest
    // unwound past their frame, e.g. through a C++ exception — would
    // otherwise sit on the stack forever and swallow a later call.
    while ctx
        .kernel
        .vector_iter_stack
        .last()
        .is_some_and(|f| f.sp_at_call < sp_now)
    {
        ctx.kernel.vector_iter_stack.pop();
    }

    // Tell "the element callback just branched back to us" apart from
    // "the element callback started an array of its own". The former
    // re-enters with the SP the callback was entered with; the latter
    // is a fresh `bl` from inside the callback's own frame, so its SP
    // is lower.
    let resuming = ctx
        .kernel
        .vector_iter_stack
        .last()
        .is_some_and(|f| f.thunk_va == thunk_va && f.sp_at_call == sp_now);

    if resuming {
        let frame = ctx
            .kernel
            .vector_iter_stack
            .last_mut()
            .expect("stack is non-empty when resuming");
        frame.i = frame.i.saturating_add(1);
    } else {
        // First entry: capture the args. Order matches the MSVC
        // prototype above.
        let p_begin = ctx.arg_u32(0)?;
        let cb_element = ctx.arg_u32(1)?;
        let n_elements = ctx.arg_u32(2)? as i32;
        let p_func = ctx.arg_u32(3)?;
        // `pCleanupCtor` is the 5th argument and lives at
        // `[sp+0]` per AAPCS. Only `??_L` actually has it, but
        // reading past the end on `??_M` is harmless (the value
        // is unused) and saves a branch here.
        let p_cleanup = ctx.arg_u32(4).unwrap_or(0);
        let saved_lr = ctx.cpu.read_reg(ArmReg::Lr)?;
        log::trace!(
            "{} begin: pBegin=0x{:08x} cb={} N={} pFunc=0x{:08x} cleanup=0x{:08x} retLR=0x{:08x} depth={}",
            ctx.thunk.label(),
            p_begin,
            cb_element,
            n_elements,
            p_func,
            p_cleanup,
            saved_lr,
            ctx.kernel.vector_iter_stack.len() + 1,
        );
        ctx.kernel.vector_iter_stack.push(VectorIterFrame {
            p_begin,
            cb_element,
            n_elements,
            p_func,
            p_cleanup,
            is_dtor,
            i: 0,
            saved_lr,
            thunk_va,
            sp_at_call: sp_now,
        });
    }

    let frame = *ctx
        .kernel
        .vector_iter_stack
        .last()
        .expect("a frame was just pushed or resumed");

    // Termination conditions:
    //   * `n_elements <= 0` — empty array, nothing to do.
    //   * `i >= n_elements` — every element processed.
    //   * `p_func == 0` — caller passed a NULL ctor/dtor pointer; on
    //     real coredll this is a guest bug that segfaults the first
    //     call. We treat it as "no-op iteration" and return cleanly
    //     so the rest of the program isn't poisoned.
    if frame.n_elements <= 0 || frame.i >= frame.n_elements || frame.p_func == 0 {
        ctx.kernel.vector_iter_stack.pop();
        ctx.cpu.write_reg(ArmReg::Lr, frame.saved_lr)?;
        // Real prototype is `void`-returning. Return 0 in R0 just so
        // the dispatcher has a defined value; callers ignore it.
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    // Compute element pointer for this iteration. `??_L` walks
    // forward, `??_M` walks backwards — the latter mirrors what
    // MSVC emits (RAII order: destruct in reverse construction
    // order).
    let elem_index: u32 = if frame.is_dtor {
        (frame.n_elements - 1 - frame.i) as u32
    } else {
        frame.i as u32
    };
    let elem_ptr = frame
        .p_begin
        .wrapping_add(elem_index.wrapping_mul(frame.cb_element));

    log::trace!(
        "{} step {}/{}: elem=0x{:08x} -> pFunc=0x{:08x}",
        ctx.thunk.label(),
        frame.i + 1,
        frame.n_elements,
        elem_ptr,
        frame.p_func,
    );

    ctx.cpu.write_reg(ArmReg::R0, elem_ptr)?;
    // Set LR so that pFunc's `bx lr` brings the CPU straight back
    // into our own thunk for the next step.
    ctx.cpu.write_reg(ArmReg::Lr, thunk_va)?;
    Ok(DispatchOutcome::JumpTo(frame.p_func))
}

// ---------- qsort ----------

// `void qsort(void *base, size_t num, size_t width,
//             int (*compar)(const void *, const void *))`
//
// Same problem as the `??_L` / `??_M` iterators above: the interesting
// part of the algorithm — the comparison — is guest code, so we cannot
// run the sort to completion inside this handler. We therefore drive a
// binary insertion sort one comparison at a time. Each call either
// starts a fresh sort or resumes the one parked in
// `KernelState::qsort_frames`, reading the previous comparison's result
// out of R0.
//
// Asphalt 2 3D needs this to build the race: it sorts its track segment
// and opponent tables right after the "LOADING" screen, and with `qsort`
// unimplemented the tables stayed in file order.
pub(super) fn qsort(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thunk_va = ctx.thunk.thunk_va;

    let mut frame = match ctx.kernel.qsort_frames.get(&thunk_va).copied() {
        Some(mut f) => {
            // Resume: R0 holds `compar(elem[i], elem[mid])`. A negative
            // result means element `i` sorts before `mid`, so the
            // insertion point is in the lower half. Ties go right,
            // which is what keeps the sort stable.
            let result = ctx.cpu.read_reg(ArmReg::R0)? as i32;
            if result < 0 {
                f.hi = f.mid;
            } else {
                f.lo = f.mid + 1;
            }
            f
        }
        None => {
            let base = ctx.arg_u32(0)?;
            let num = ctx.arg_u32(1)?;
            let width = ctx.arg_u32(2)?;
            let compar = ctx.arg_u32(3)?;
            let saved_lr = ctx.cpu.read_reg(ArmReg::Lr)?;
            log::trace!(
                "qsort: base=0x{base:08x} num={num} width={width} compar=0x{compar:08x} retLR=0x{saved_lr:08x}"
            );
            // Nothing to do for an empty / single-element array, a
            // zero-width element, or a NULL comparator. Real coredll
            // would fault on the last one; returning cleanly keeps a
            // guest bug from taking the whole emulator down.
            if num < 2 || width == 0 || compar == 0 {
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            QsortFrame {
                base,
                num,
                width,
                compar,
                i: 1,
                lo: 0,
                hi: 1,
                mid: 0,
                saved_lr,
            }
        }
    };

    loop {
        if frame.lo < frame.hi {
            // Still searching for element `i`'s insertion point.
            frame.mid = frame.lo + (frame.hi - frame.lo) / 2;
            let a = frame.base.wrapping_add(frame.i.wrapping_mul(frame.width));
            let b = frame.base.wrapping_add(frame.mid.wrapping_mul(frame.width));
            ctx.cpu.write_reg(ArmReg::R0, a)?;
            ctx.cpu.write_reg(ArmReg::R1, b)?;
            // `compar`'s `bx lr` lands back in this thunk, which
            // re-enters us with the result in R0.
            ctx.cpu.write_reg(ArmReg::Lr, thunk_va)?;
            let target = frame.compar;
            ctx.kernel.qsort_frames.insert(thunk_va, frame);
            return Ok(DispatchOutcome::JumpTo(target));
        }

        // Search finished: `lo` is where element `i` belongs. Rotate
        // `[lo, i]` right by one so the element lands there. This is
        // the only part that touches memory, and it is a pure host-side
        // move — no guest round-trip needed.
        if frame.lo < frame.i {
            let width = frame.width as usize;
            let elem_i = frame.base.wrapping_add(frame.i.wrapping_mul(frame.width));
            let elem_lo = frame.base.wrapping_add(frame.lo.wrapping_mul(frame.width));
            let key = ctx.cpu.read_mem(elem_i, frame.width)?;
            let span = (frame.i - frame.lo) as usize * width;
            let block = ctx.cpu.read_mem(elem_lo, span as u32)?;
            ctx.cpu
                .write_mem(elem_lo.wrapping_add(frame.width), &block)?;
            ctx.cpu.write_mem(elem_lo, &key)?;
        }

        frame.i += 1;
        if frame.i >= frame.num {
            // Sorted. Hand control back to qsort's caller.
            ctx.kernel.qsort_frames.remove(&thunk_va);
            ctx.cpu.write_reg(ArmReg::Lr, frame.saved_lr)?;
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        frame.lo = 0;
        frame.hi = frame.i;
    }
}

// ---------- /GS stack-cookie helpers (`__security_gen_cookie` / `__report_gsfailure`) ----------
//
// `coredll.dll` exports the two halves of the MSVC `/GS` stack
// protector at ordinals 1875 / 1876. The compiler emits
//
// ```asm
//   prologue: ldr r0, =__security_cookie ; ldr r0, [r0]
//             eor r0, r0, sp
//             str r0, [sp, #N]            ; local cookie
//   epilogue: ldr r1, [sp, #N]
//             eor r1, r1, sp
//             ldr r0, =__security_cookie
//             ldr r0, [r0]
//             cmp r0, r1
//             bne __security_check_cookie_fail   ; tail-calls __report_gsfailure
// ```
//
// in every `/GS`-instrumented function. The runtime piece, in
// pseudo-C straight from the leaked WinCE 5.0 / 6.0 CRT source
// (`gs_support.c`):
//
// ```c
// DWORD __security_gen_cookie(void)  // ordinal 1875
// {
//     DWORD cookie;
//     SYSTEMTIME st;
//     LARGE_INTEGER pc;
//
//     GetSystemTime(&st);
//     QueryPerformanceCounter(&pc);
//
//     cookie  = ((DWORD)st.wMilliseconds << 16) | st.wMonth;
//     cookie ^= (DWORD)pc.LowPart;
//     cookie ^= GetTickCount();
//     cookie ^= (DWORD)GetCurrentProcessId();
//     cookie ^= (DWORD)GetCurrentThreadId();
//     // Force the cookie into the [1, 0xFFFFFFFE] range — `/GS`
//     // uses `0` and `0xFFFFFFFF` to mean "uninitialised".
//     if (cookie == 0)           cookie = 0xBB40E64Du;
//     if (cookie == 0xFFFFFFFFu) cookie ^= 0xBB40E64Du;
//     return cookie;
// }
//
// DECLSPEC_NORETURN
// void __report_gsfailure(void)      // ordinal 1876
// {
//     RaiseException(STATUS_STACK_BUFFER_OVERRUN, 0, 0, NULL);
//     // Unreachable — RaiseException tears the process down.
//     for (;;) ;
// }
// ```
//
// PocketHLE's HLE wrinkle: PE images built by the MSVC ARM/Thumb
// toolchain (this is the case for every Pocket PC retail title)
// generate `__security_check_cookie` as a *two*-step test, not a
// straight equality:
//
//     ldr     ip, =__security_cookie
//     ldr     ip, [ip]                 ; ip = current global
//     cmp     r0, ip                   ; r0 = saved cookie
//     lsrseq  ip, r0, #16              ; if equal, recompute flags from r0>>16
//     bxeq    lr                       ; return iff equal AND r0>>16 == 0
//     ; …falls through to bl __report_gsfailure…
//
// In other words MSVC's ARM /GS lib enforces the invariant that
// `__security_cookie`'s top 16 bits are *always zero*. Anything with
// the high half set is treated as a smashed return address and
// triggers `__report_gsfailure`. (Confirmed by disassembling
// `__security_check_cookie` out of every ARM PocketPC binary we have
// — Zuma's lives at VA 0x00112098 in `ZUMAPP~1.002`.) The MSVC ARM
// CRT picks `0x0000_B064` as the linker-baked placeholder for
// `__security_cookie` precisely because it satisfies the >>16
// constraint, and `__security_init_cookie` likewise generates a
// 16-bit-only cookie on this platform.
//
// Real WinCE coredll's `__security_gen_cookie` synthesises a fresh
// cookie from per-thread / per-process state, then masks it so the
// upper half stays zero. Under HLE we can't intercept the binary's
// own instrumentation, so we *must* hand back a value that satisfies
// the >>16 constraint or every instrumented epilogue in the process
// will trip the cookie check, regardless of whether the global
// matches the saved copy.
//
// We return the canonical MSVC-ARM placeholder `0x0000_B064`. That
// value is the literal the WinCE / VS2008 ARM linkers stamp into
// `__security_cookie` at static-init time, so when
// `__security_init_cookie` writes our return value back into the
// global it's byte-identical to what every prologue snapshotted at
// the moment of the cookie load. Cached in
// `KernelState::security_cookie` for symmetry with the real
// implementation (which never recomputes on subsequent calls) and so
// future state inspectors hand back the same constant for the life
// of the process.
const MSVC_ARM_DEFAULT_SECURITY_COOKIE: u32 = 0x0000_B064;

pub(super) fn security_gen_cookie(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.security_cookie == 0 {
        ctx.kernel.security_cookie = MSVC_ARM_DEFAULT_SECURITY_COOKIE;
        log::debug!(
            "__security_gen_cookie: returning MSVC-ARM default 0x{:08x} for process \
             (matches the linker-baked __security_cookie placeholder, so init is a no-op)",
            ctx.kernel.security_cookie
        );
    }
    Ok(DispatchOutcome::ReturnedR0(ctx.kernel.security_cookie))
}

pub(super) fn report_gsfailure(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // `__report_gsfailure` is `__declspec(noreturn)` in the SDK
    // header. On real WinCE it `RaiseException(STATUS_STACK_BUFFER_OVERRUN)`s,
    // which the kernel turns into process termination. The closest
    // equivalent we have under HLE is a graceful `Halt` — and crucially
    // we must NOT fall through to `ReturnedR0` because that would let
    // the corrupted-stack guest code keep running.
    let lr = ctx.cpu.read_reg(ArmReg::Lr).unwrap_or(0);
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap_or(0);
    let r0 = ctx.cpu.read_reg(ArmReg::R0).unwrap_or(0);
    let mut nearby = String::new();
    for off in [-0x10i32, -0xc, -0x8, -0x4, 0, 0x4, 0x8, 0xc, 0x10] {
        let a = (sp as i64 + off as i64) as u32;
        if let Ok(b) = ctx.cpu.read_mem(a, 4) {
            let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            nearby.push_str(&format!(" [sp{:+#x}]=0x{:08x}", off, v));
        }
    }
    log::error!(
        "guest invoked coredll!__report_gsfailure (#1876) from LR=0x{:08x} SP=0x{:08x} R0=0x{:08x}: \
         /GS stack-cookie mismatch detected, halting process. nearby:{}",
        lr,
        sp,
        r0,
        nearby,
    );
    Ok(DispatchOutcome::Halt)
}

// ---------- process / time ----------
pub(super) fn read_guest_regs(cpu: &mut dyn pocket_cpu::Cpu) -> Result<[u32; 17], KernelError> {
    let regs = [
        ArmReg::R0,
        ArmReg::R1,
        ArmReg::R2,
        ArmReg::R3,
        ArmReg::R4,
        ArmReg::R5,
        ArmReg::R6,
        ArmReg::R7,
        ArmReg::R8,
        ArmReg::R9,
        ArmReg::R10,
        ArmReg::R11,
        ArmReg::R12,
        ArmReg::Sp,
        ArmReg::Lr,
        ArmReg::Pc,
        ArmReg::Cpsr,
    ];
    let mut values = [0u32; 17];
    for (index, reg) in regs.into_iter().enumerate() {
        values[index] = cpu.read_reg(reg)?;
    }
    Ok(values)
}

// ---------- CRT prologue helpers ----------

/// `void __chkstk(void)` on Windows ARM is the stack-probe routine
/// inserted by the MS C compiler for any function whose locals exceed
/// one page. The real implementation walks down the stack a page at a
/// time, touching each page so the OS can grow the stack guard.
///
/// Under HLE we map the entire stack up front, so there is nothing to
/// probe — we just return immediately.
pub(super) fn chkstk(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `int _setjmp(jmp_buf env)` — saves callee-saved registers + SP +
/// LR into the buffer at `r0` and returns 0. On a subsequent
/// [`longjmp`] the dispatcher restores the registers and resumes at
/// the saved LR.
///
/// jmp_buf layout used by the MS ARM compiler (40 bytes of register state):
///   `[r4, r5, r6, r7, r8, r9, r10, r11, sp, lr]`
pub(crate) fn setjmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let regs_to_save = [
        ArmReg::R4,
        ArmReg::R5,
        ArmReg::R6,
        ArmReg::R7,
        ArmReg::R8,
        ArmReg::R9,
        ArmReg::R10,
        ArmReg::R11,
        ArmReg::Sp,
        ArmReg::Lr,
    ];
    let mut blob = Vec::with_capacity(regs_to_save.len() * 4);
    for r in regs_to_save {
        let v = ctx.cpu.read_reg(r)?;
        blob.extend_from_slice(&v.to_le_bytes());
    }
    ctx.cpu.write_mem(buf, &blob)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `void longjmp(jmp_buf env, int value)` — restores the buffer and
/// returns from the matching `_setjmp` with `value`.
pub(crate) fn longjmp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(0)?;
    let val = ctx.arg_u32(1)?;
    let regs_to_restore = [
        ArmReg::R4,
        ArmReg::R5,
        ArmReg::R6,
        ArmReg::R7,
        ArmReg::R8,
        ArmReg::R9,
        ArmReg::R10,
        ArmReg::R11,
        ArmReg::Sp,
        ArmReg::Lr,
    ];
    // An invalid nonlocal return cannot be converted into successful execution
    // at the throw site's LR. Validate before changing any saved register.
    let blob = ctx.cpu.read_mem(buf, regs_to_restore.len() as u32 * 4)?;
    let target_sp = u32::from_le_bytes(blob[32..36].try_into().unwrap());
    let target_lr = u32::from_le_bytes(blob[36..40].try_into().unwrap());
    if target_lr == 0 {
        return Err(KernelError::Dispatch(
            "longjmp has a null return target".into(),
        ));
    }
    ctx.cpu.check_guest_access(target_sp, 4, Prot::READ)?;
    if nonlocal_return::pending(ctx, target_sp) {
        crate::callback_unwind::preflight(ctx, target_sp)?;
        return nonlocal_return::start(ctx);
    }
    crate::callback_unwind::to_stack(ctx, target_sp)?;
    for (i, r) in regs_to_restore.iter().enumerate() {
        let off = i * 4;
        let v = u32::from_le_bytes([blob[off], blob[off + 1], blob[off + 2], blob[off + 3]]);
        ctx.cpu.write_reg(*r, v)?;
    }
    // longjmp must return `value` (or 1 if value == 0) from setjmp's
    // call site. The dispatcher will write our return into r0 and
    // resume at LR — and the LR we just restored is exactly the
    // return address of the original setjmp.
    let ret = if val == 0 { 1 } else { val };
    Ok(DispatchOutcome::ReturnedR0(ret))
}

/// `_except_handler3` is the per-frame handler the MS C compiler
/// installs for `__try`/`__except` blocks. With no SEH machinery in
/// HLE we simply tell the runtime that we did not handle the
/// exception — `ExceptionContinueSearch == 1`.
pub(super) fn except_handler3(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}

// ---------- ARMv4 soft-float helpers ----------
//
// AAPCS calling convention without VFP:
//   - single-precision floats are bit-cast to u32 and passed/returned in
//     integer registers (r0 for first arg, r1 for second, ...).
//   - double-precision floats are bit-cast to u64 and passed in
//     consecutive register pairs r0:r1 (low:high) and r2:r3.
//   - 64-bit returns go in r0:r1.
//
// The actual symbol names come from the EVC4 / Microsoft Visual C
// runtime for ARM Pocket PC. `s` suffix = single-precision, `d` = double.
pub(super) fn read_f32(ctx: &mut CallCtx<'_>, idx: u8) -> Result<f32, KernelError> {
    Ok(f32::from_bits(ctx.arg_u32(idx)?))
}

pub(super) fn read_f64(ctx: &mut CallCtx<'_>, idx_lo: u8) -> Result<f64, KernelError> {
    let lo = ctx.arg_u32(idx_lo)? as u64;
    let hi = ctx.arg_u32(idx_lo + 1)? as u64;
    Ok(f64::from_bits((hi << 32) | lo))
}

pub(super) fn ret_f32(v: f32) -> DispatchOutcome {
    DispatchOutcome::ReturnedR0(v.to_bits())
}

pub(super) fn ret_f64(v: f64) -> DispatchOutcome {
    let bits = v.to_bits();
    DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32)
}

pub(super) fn soft_adds(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_f32(ctx, 0)? + read_f32(ctx, 1)?))
}

pub(super) fn soft_subs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_f32(ctx, 0)? - read_f32(ctx, 1)?))
}

pub(super) fn soft_muls(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_f32(ctx, 0)? * read_f32(ctx, 1)?))
}

pub(super) fn soft_divs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ret_f32(read_f32(ctx, 0)? / read_f32(ctx, 1)?);
    ctx.cpu.account_math(pocket_cpu::RuntimeMath::SingleDivide);
    Ok(result)
}

pub(super) fn soft_negs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(-read_f32(ctx, 0)?))
}

pub(super) fn soft_cmps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = read_f32(ctx, 0)?;
    let b = read_f32(ctx, 1)?;
    let r: i32 = if a < b {
        -1
    } else if a > b {
        1
    } else {
        0
    };
    Ok(DispatchOutcome::ReturnedR0(r as u32))
}

pub(super) fn soft_eqs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? == read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_nes(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? != read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_lts(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? < read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_les(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? <= read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_gts(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? > read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_ges(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f32(ctx, 0)? >= read_f32(ctx, 1)?) as u32,
    ))
}

pub(super) fn soft_itos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(ctx.arg_u32(0)? as i32 as f32))
}

pub(super) fn soft_utos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(ctx.arg_u32(0)? as f32))
}

pub(super) fn soft_stoi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(read_f32(ctx, 0)? as i32 as u32))
}

// Keep the MIPS helper independent of ARM fixed-point conversion rules.
pub(super) fn soft_fptoul(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = read_f32(ctx, 0)?;
    let word = if v.is_finite() { v as u32 } else { 0 };
    Ok(DispatchOutcome::ReturnedR0(word))
}

pub(super) fn soft_stou(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = read_f32(ctx, 0)?;
    // Match the native ARM __stou path for signed fixed-point intermediates.
    // Rust's saturating f32 -> u32 cast matches VCVT.U32 for positive
    // overflow (including +infinity) and NaN. Only signed intermediates
    // in range need conversion through i32.
    let r = if (i32::MIN as f32..0.0).contains(&v) {
        (v as i32) as u32
    } else {
        v as u32
    };
    Ok(DispatchOutcome::ReturnedR0(r))
}

pub(super) fn soft_stoi64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // The source is a single in R0; R1 is not an argument. Carmageddon
    // calls this helper throughout its frame loop with unrelated data in R1.
    Ok(ret_i64(read_f32(ctx, 0)? as i64))
}

pub(super) fn soft_stou64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = read_f32(ctx, 0)?;
    let r = if v < 0.0 || !v.is_finite() {
        0
    } else {
        v as u64
    };
    Ok(DispatchOutcome::ReturnedR0R1(r as u32, (r >> 32) as u32))
}

pub(super) fn soft_stod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(read_f32(ctx, 0)? as f64))
}

pub(super) fn soft_addd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ret_f64(read_f64(ctx, 0)? + read_f64(ctx, 2)?);
    ctx.cpu
        .account_math(pocket_cpu::RuntimeMath::DoubleArithmetic);
    Ok(result)
}

pub(super) fn soft_subd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ret_f64(read_f64(ctx, 0)? - read_f64(ctx, 2)?);
    ctx.cpu
        .account_math(pocket_cpu::RuntimeMath::DoubleArithmetic);
    Ok(result)
}

pub(super) fn soft_muld(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ret_f64(read_f64(ctx, 0)? * read_f64(ctx, 2)?);
    ctx.cpu
        .account_math(pocket_cpu::RuntimeMath::DoubleArithmetic);
    Ok(result)
}

pub(super) fn soft_divd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = ret_f64(read_f64(ctx, 0)? / read_f64(ctx, 2)?);
    ctx.cpu.account_math(pocket_cpu::RuntimeMath::DoubleDivide);
    Ok(result)
}

pub(super) fn soft_negd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(-read_f64(ctx, 0)?))
}

pub(super) fn soft_cmpd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = read_f64(ctx, 0)?;
    let b = read_f64(ctx, 2)?;
    let r: i32 = if a < b {
        -1
    } else if a > b {
        1
    } else {
        0
    };
    Ok(DispatchOutcome::ReturnedR0(r as u32))
}

pub(super) fn soft_eqd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? == read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_ned(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? != read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_ltd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? < read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_led(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? <= read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_gtd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? > read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_ged(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (read_f64(ctx, 0)? >= read_f64(ctx, 2)?) as u32,
    ))
}

pub(super) fn soft_itod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(ctx.arg_u32(0)? as i32 as f64))
}

pub(super) fn soft_utod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(ctx.arg_u32(0)? as f64))
}

pub(super) fn soft_dtoi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(read_f64(ctx, 0)? as i32 as u32))
}

pub(super) fn soft_dtou(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = read_f64(ctx, 0)?;
    let r = if v < 0.0 || !v.is_finite() {
        0
    } else {
        v as u32
    };
    Ok(DispatchOutcome::ReturnedR0(r))
}
/// The MS ARM CE CRT's 64-bit integer <-> floating point helpers.
///
/// SkyForce Reloaded's first-run benchmark converts the tick deltas it
/// measures (`__int64`) to `double` before dividing, so a missing
/// `__i64tod` left it comparing garbage and the "BENCHMARKING PLEASE
/// WAIT..." screen never finished.
fn read_i64(ctx: &mut CallCtx<'_>, idx_lo: u8) -> Result<i64, KernelError> {
    let lo = ctx.arg_u32(idx_lo)? as u64;
    let hi = ctx.arg_u32(idx_lo + 1)? as u64;
    Ok(((hi << 32) | lo) as i64)
}

pub(super) fn ret_i64(v: i64) -> DispatchOutcome {
    let bits = v as u64;
    DispatchOutcome::ReturnedR0R1(bits as u32, (bits >> 32) as u32)
}

pub(super) fn soft_i64tod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(read_i64(ctx, 0)? as f64))
}

pub(super) fn soft_u64tod(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f64(read_i64(ctx, 0)? as u64 as f64))
}

pub(super) fn soft_i64tos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_i64(ctx, 0)? as f32))
}

pub(super) fn soft_u64tos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_i64(ctx, 0)? as u64 as f32))
}

pub(super) fn soft_dtoi64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_i64(read_f64(ctx, 0)? as i64))
}

pub(super) fn soft_dtou64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let v = read_f64(ctx, 0)?;
    let r = if v < 0.0 || !v.is_finite() {
        0
    } else {
        v as u64
    };
    Ok(DispatchOutcome::ReturnedR0R1(r as u32, (r >> 32) as u32))
}

pub(super) fn soft_dtos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(ret_f32(read_f64(ctx, 0)? as f32))
}

/// `_fpreset` — reset the floating-point unit to its default state.
///
/// On the device this clears the pending FP exception flags and restores
/// the default rounding mode and precision. We never raise guest FP
/// exceptions and never change the rounding mode away from the default,
/// so the state it would reset to is the state we are always in and there
/// is nothing to do. `void` return, so r0 does not matter.
///
/// CeGCC's startup calls this unconditionally before `main`, so leaving it
/// unimplemented put a warning on the very first dispatched call of every
/// mingw32ce binary.
pub(super) fn crt_fpreset(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

// ---------- ARM compiler integer division helpers ----------

/// `__rt_sdiv(int divisor in r0, int dividend in r1) -> {r0=quot, r1=rem}`
pub(super) fn rt_sdiv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = ctx.arg_u32(0)? as i32;
    let n = ctx.arg_u32(1)? as i32;
    ctx.cpu.account_math(pocket_cpu::RuntimeMath::IntegerDivide);
    if d == 0 {
        return Ok(DispatchOutcome::ReturnedR0R1(0, 0));
    }
    let q = n.wrapping_div(d) as u32;
    let r = n.wrapping_rem(d) as u32;
    Ok(DispatchOutcome::ReturnedR0R1(q, r))
}

pub(super) fn rt_udiv(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    ctx.cpu.account_math(pocket_cpu::RuntimeMath::IntegerDivide);
    if d == 0 {
        return Ok(DispatchOutcome::ReturnedR0R1(0, 0));
    }
    Ok(DispatchOutcome::ReturnedR0R1(n / d, n % d))
}

enum OperandOrder {
    DivisorFirst,
    DividendFirst,
}
enum Division {
    SignedQuotient,
    UnsignedQuotient,
    SignedRemainder,
    UnsignedRemainder,
}
impl Division {
    fn evaluate(&self, order: OperandOrder, first: u64, second: u64) -> u64 {
        let (n, d) = match order {
            OperandOrder::DivisorFirst => (second, first),
            OperandOrder::DividendFirst => (first, second),
        };
        if d == 0 {
            return 0;
        }
        match self {
            Self::SignedQuotient => (n as i64).wrapping_div(d as i64) as u64,
            Self::SignedRemainder => (n as i64).wrapping_rem(d as i64) as u64,
            Self::UnsignedQuotient => n / d,
            Self::UnsignedRemainder => n % d,
        }
    }
}
fn divide_pair(
    ctx: &mut CallCtx<'_>,
    order: OperandOrder,
    operation: Division,
) -> Result<DispatchOutcome, KernelError> {
    let first = (u64::from(ctx.arg_u32(1)?) << 32) | u64::from(ctx.arg_u32(0)?);
    let second = (u64::from(ctx.arg_u32(3)?) << 32) | u64::from(ctx.arg_u32(2)?);
    ctx.cpu.account_math(match operation {
        Division::SignedQuotient | Division::SignedRemainder => {
            pocket_cpu::RuntimeMath::SignedDivide64
        }
        Division::UnsignedQuotient | Division::UnsignedRemainder => {
            pocket_cpu::RuntimeMath::UnsignedDivide64
        }
    });
    let value = operation.evaluate(order, first, second);
    Ok(DispatchOutcome::ReturnedR0R1(
        value as u32,
        (value >> 32) as u32,
    ))
}

#[test]
fn pair_division_obeys_both_abis_and_wraps_signed_overflow() {
    use Division::*;
    use OperandOrder::*;
    for (a, b) in [
        (0, 0),
        (1, 0),
        (u64::MAX, 7),
        (i64::MIN as u64, u64::MAX),
        (12345678901234, 10000),
    ] {
        for (op, expected) in [
            (UnsignedQuotient, a.checked_div(b).unwrap_or_default()),
            (UnsignedRemainder, a.checked_rem(b).unwrap_or_default()),
            (
                SignedQuotient,
                if b == 0 {
                    0
                } else {
                    (a as i64).wrapping_div(b as i64) as u64
                },
            ),
            (
                SignedRemainder,
                if b == 0 {
                    0
                } else {
                    (a as i64).wrapping_rem(b as i64) as u64
                },
            ),
        ] {
            assert_eq!(op.evaluate(DividendFirst, a, b), expected);
            assert_eq!(op.evaluate(DivisorFirst, b, a), expected);
        }
    }
}
pub(super) fn rt_sdiv64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DivisorFirst, Division::SignedQuotient)
}

pub(super) fn rt_udiv64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DivisorFirst, Division::UnsignedQuotient)
}

pub(super) fn rt_urem64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DivisorFirst, Division::UnsignedRemainder)
}

pub(super) fn rt_srem64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DivisorFirst, Division::SignedRemainder)
}

/// `__rt_udiv64by64(uint64 dividend /*r0:r1*/, uint64 divisor /*r2:r3*/)`
/// — quotient in `r0:r1`.
///
/// Note the operand order: the 32-bit `__rt_udiv` helper is
/// divisor-first, but the explicit 64-by-64 helpers are not. Both
/// orders are indistinguishable for small values, which is why the
/// bug survived until a game divided a `FILETIME` by 10000.
pub(super) fn rt_udiv64by64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DividendFirst, Division::UnsignedQuotient)
}

/// Low 64 bits of the product; signed and unsigned multiplication agree here.
pub(super) fn mips_ll_mul(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = u64::from(ctx.arg_u32(0)?) | (u64::from(ctx.arg_u32(1)?) << 32);
    let b = u64::from(ctx.arg_u32(2)?) | (u64::from(ctx.arg_u32(3)?) << 32);
    let product = a.wrapping_mul(b);
    Ok(DispatchOutcome::ReturnedR0R1(
        product as u32,
        (product >> 32) as u32,
    ))
}

/// `__rt_sdiv64by64(int64 dividend, int64 divisor)` — quotient in `r0:r1`.
pub(super) fn rt_sdiv64by64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DividendFirst, Division::SignedQuotient)
}

/// `__rt_urem64by64(uint64 dividend, uint64 divisor)` — remainder in `r0:r1`.
pub(super) fn rt_urem64by64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(
        ctx,
        OperandOrder::DividendFirst,
        Division::UnsignedRemainder,
    )
}

/// `__rt_srem64by64(int64 dividend, int64 divisor)` — remainder in `r0:r1`.
pub(super) fn rt_srem64by64(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    divide_pair(ctx, OperandOrder::DividendFirst, Division::SignedRemainder)
}

pub(super) fn rt_srsh(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Arithmetic right shift of a 64-bit value: r0 lo, r1 hi, r2 shift.
    let lo = ctx.arg_u32(0)?;
    let hi = ctx.arg_u32(1)?;
    let s = ctx.arg_u32(2)? & 63;
    let v = ((hi as u64) << 32 | lo as u64) as i64 >> s;
    Ok(DispatchOutcome::ReturnedR0R1(v as u32, (v >> 32) as u32))
}

pub(super) fn rt_sdiv10(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)? as i32;
    let q = n.wrapping_div(10) as u32;
    let r = n.wrapping_rem(10) as u32;
    Ok(DispatchOutcome::ReturnedR0R1(q, r))
}

pub(super) fn rt_udiv10(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0R1(n / 10, n % 10))
}

/// `unsigned __rt_urem(unsigned divisor, unsigned dividend)`.
pub(super) fn rt_urem(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = ctx.arg_u32(0)?;
    let n = ctx.arg_u32(1)?;
    if d == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(n % d))
}

/// `int __rt_srem(int divisor, int dividend)`.
pub(super) fn rt_srem(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let d = ctx.arg_u32(0)? as i32;
    let n = ctx.arg_u32(1)? as i32;
    if d == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(n.wrapping_rem(d) as u32))
}

pub(super) const TIMERR_NOCANDO: u32 = 97;

pub(super) fn switch_guest_fp(ctx: &mut CallCtx<'_>, next: usize) -> Result<(), KernelError> {
    pocket_kernel::switch_thread_fp(
        ctx.cpu,
        &mut ctx.kernel.guest_fpscr,
        &mut ctx.kernel.guest_nonvolatile_vfp,
        ctx.kernel.current_thread,
        next,
    )?;
    ctx.kernel.switch_dialog_callbacks(next);
    Ok(())
}

// ARM FPSCR cumulative exceptions (IOC through IXC) have the reverse
// bit order of the five IEEE exception flags returned by the CE CRT.
fn crt_fp_status(fpscr: u32) -> u32 {
    fpscr.reverse_bits() >> 27
}

pub(super) fn status_fp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(crt_fp_status(
        ctx.cpu.read_fpscr()?,
    )))
}

pub(super) fn clear_fp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let fpscr = ctx.cpu.read_fpscr()?;
    ctx.cpu.write_fpscr(fpscr & !0x1f)?;
    Ok(DispatchOutcome::ReturnedR0(crt_fp_status(fpscr)))
}

pub(super) fn crt_fp_word(fpscr: u32) -> u32 {
    let masks = [0x10, 0x08, 0x04, 0x02, 0x01, 0x80000];
    let mut word = 0;
    for (bit, mask) in [8, 9, 10, 11, 12, 15].into_iter().zip(masks) {
        if fpscr & (1 << bit) == 0 {
            word |= mask;
        }
    }
    word |= match (fpscr >> 22) & 3 {
        1 => 0x200,
        2 => 0x100,
        3 => 0x300,
        _ => 0,
    };
    if fpscr & (1 << 24) != 0 {
        word |= 0x0100_0000;
    }
    word
}

pub(super) fn control_fp(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let new = ctx.arg_u32(0)?;
    let requested = ctx.arg_u32(1)?;
    let mut fpscr = ctx.cpu.read_fpscr()?;
    let old = crt_fp_word(fpscr);
    // ARM has fixed IEEE precision/infinity behavior. _controlfp also
    // leaves the denormal-operand exception mask unchanged (_control87 differs).
    let mask = requested & ((FP_EXCEPTION_MASK & !0x80000) | FP_ROUND_MASK | FP_DENORMAL_MASK);
    let value = (old & !mask) | (new & mask);
    for (bit, crt_mask) in [0x10, 0x08, 0x04, 0x02, 0x01].into_iter().enumerate() {
        if mask & crt_mask != 0 {
            let arm_mask = 1 << (8 + bit);
            if value & crt_mask == 0 {
                fpscr |= arm_mask;
            } else {
                fpscr &= !arm_mask;
            }
        }
    }
    if mask & FP_ROUND_MASK != 0 {
        let rounding = match value & FP_ROUND_MASK {
            0x100 => 2,
            0x200 => 1,
            0x300 => 3,
            _ => 0,
        };
        fpscr = (fpscr & !(3 << 22)) | (rounding << 22);
    }
    if mask & FP_DENORMAL_MASK != 0 {
        if value & FP_DENORMAL_MASK == 0 {
            fpscr &= !(1 << 24);
        } else {
            fpscr |= 1 << 24;
        }
    }
    ctx.cpu.write_fpscr(fpscr)?;
    ctx.kernel
        .guest_fpscr
        .insert(ctx.kernel.current_thread, fpscr);
    Ok(DispatchOutcome::ReturnedR0(crt_fp_word(fpscr)))
}

#[test]
fn mips_fptoul_retains_its_unsigned_conversion() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (value, word) in [
        (-1.75_f32, 0),
        (f32::INFINITY, 0),
        (f32::NAN, 0),
        (3.75, 3),
        (3221225472.0, 0xc000_0000),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "__fptoul",
                &[value.to_bits()]
            ),
            DispatchOutcome::ReturnedR0(word)
        );
    }
}

#[cfg(test)]
#[test]
fn stou_dispatch_preserves_signed_words_and_unsigned_range() {
    use crate::bluetooth::tests::{call, setup};
    let (mut cpu, mut kernel, mut dispatcher) = setup();
    for (value, word) in [
        (-51471.86_f32, (-51471_i32) as u32),
        (-0.5, 0),
        (3.75, 3),
        (3221225472.0, 0xc000_0000),
        (i32::MIN as f32, 0x8000_0000),
        (f32::from_bits(0xcf00_0001), 0),
        (f32::INFINITY, u32::MAX),
        (f32::MAX, u32::MAX),
        (f32::NAN, 0),
        (f32::NEG_INFINITY, 0),
    ] {
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "__stou",
                &[value.to_bits()]
            ),
            DispatchOutcome::ReturnedR0(word)
        );
    }
}
