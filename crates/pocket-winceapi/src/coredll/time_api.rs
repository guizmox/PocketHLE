//! WinCE wall-clock, FILETIME and interval clock entry points.

use super::{set_thread_error, ERROR_INVALID_PARAMETER};
use crate::datetime::{civil_from_days, days_from_civil};
use crate::CallCtx;
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

pub(super) fn get_idle_time(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // CE returns MAXDWORD when the platform has no idle-time counter.
    Ok(DispatchOutcome::ReturnedR0(u32::MAX))
}

pub(crate) fn get_tick_count(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        pocket_kernel::guest_clock::tick_ms(),
    ))
}

pub(super) fn time_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(0)?;
    if out != 0 && !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(u32::MAX));
    }
    let ft = ctx
        .kernel
        .object_handles
        .services
        .filetime()
        .map_err(|e| KernelError::Dispatch(format!("device clock: {e}")))?;
    let seconds = (i128::from(ft) - 116444736000000000).div_euclid(10000000) as u32;
    if out != 0 {
        ctx.cpu.write_mem(out, &seconds.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(seconds))
}

pub(super) fn monotonic_micros() -> u64 {
    pocket_kernel::guest_clock::performance_micros()
}

/// `void GetSystemTime(LPSYSTEMTIME lpSystemTime)` /
/// `void GetLocalTime(LPSYSTEMTIME lpSystemTime)` — fill a
/// `SYSTEMTIME` struct (16 bytes of `WORD`s):
///   wYear, wMonth, wDayOfWeek, wDay, wHour, wMinute, wSecond, wMilli
pub(super) fn get_system_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let buf: Vec<u8> = crate::datetime::at_filetime(
        ctx.kernel
            .object_handles
            .services
            .filetime()
            .map_err(|e| KernelError::Dispatch(format!("device clock: {e}")))?,
    )
    .iter()
    .flat_map(|v| v.to_le_bytes())
    .collect();
    ctx.cpu.write_mem(p, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `void GetSystemTimeAsFileTime(LPFILETIME lpSystemTimeAsFileTime)`
/// / `void GetCurrentFT(LPFILETIME)` — fill a `FILETIME`
/// (`{ DWORD dwLowDateTime; DWORD dwHighDateTime; }`) with the
/// number of 100-ns intervals since 1601-01-01 UTC. Real Windows
/// games (and Pocket PC games) seed PRNGs from this value, and
/// `GetCurrentFT` is the WinCE-specific ordinal-only export.
pub(super) fn get_system_time_as_file_time(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let ft = ctx
        .kernel
        .object_handles
        .services
        .filetime()
        .map_err(|e| KernelError::Dispatch(format!("device clock: {e}")))?;
    let lo = (ft & 0xFFFF_FFFF) as u32;
    let hi = (ft >> 32) as u32;
    let mut buf = [0u8; 8];
    buf[0..4].copy_from_slice(&lo.to_le_bytes());
    buf[4..8].copy_from_slice(&hi.to_le_bytes());
    ctx.cpu.write_mem(p, &buf)?;
    // `GetCurrentFT` is documented to also return its argument in
    // the WinCE OAL implementation; harmless either way.
    Ok(DispatchOutcome::ReturnedR0(p))
}

/// `BOOL QueryPerformanceCounter(LARGE_INTEGER *count)` — fill the
/// 8-byte counter with a monotonically-increasing tick value.
pub(super) fn query_performance_counter(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    // Performance ticks measure intervals, independently of wall-clock edits.
    // A Unix-epoch magnitude also destroys precision in legacy float timers.
    let now = monotonic_micros();
    let lo = (now & 0xFFFF_FFFF) as u32;
    let hi = (now >> 32) as u32;
    let mut buf = [0u8; 8];
    buf[0..4].copy_from_slice(&lo.to_le_bytes());
    buf[4..8].copy_from_slice(&hi.to_le_bytes());
    ctx.cpu.write_mem(p, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL QueryPerformanceFrequency(LARGE_INTEGER *freq)` — we use
/// microseconds in the counter, so report `1_000_000`.
pub(super) fn query_performance_frequency(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut buf = [0u8; 8];
    buf[0..4].copy_from_slice(&1_000_000u32.to_le_bytes());
    ctx.cpu.write_mem(p, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `DWORD timeGetTime(void)` — millisecond tick count. Reuses the
/// same counter as `GetTickCount` so the two stay consistent.
pub(super) fn time_get_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get_tick_count(ctx)
}

/// `BOOL SystemTimeToFileTime(const SYSTEMTIME *lpSystemTime,
///                              LPFILETIME lpFileTime)`.
/// Encodes the SYSTEMTIME (16 bytes) into a 64-bit FILETIME measured
/// in 100-ns ticks since 1601-01-01 UTC. Pocket PC games use this
/// to time stamp save files.
pub(super) fn system_time_to_file_time(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p_st = ctx.arg_u32(0)?;
    let p_ft = ctx.arg_u32(1)?;
    if p_st == 0 || p_ft == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let raw = ctx.cpu.read_mem(p_st, 16)?;
    let st = std::array::from_fn(|i| u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]));
    let Some(ticks) = crate::datetime::checked_filetime(st) else {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    ctx.cpu.write_mem(p_ft, &ticks.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL FileTimeToSystemTime(const FILETIME *lpFileTime,
///                              LPSYSTEMTIME lpSystemTime)`.
pub(super) fn file_time_to_system_time(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let p_ft = ctx.arg_u32(0)?;
    let p_st = ctx.arg_u32(1)?;
    if p_ft == 0 || p_st == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let ft = ctx.cpu.read_mem(p_ft, 8)?;
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&ft);
    let ticks = u64::from_le_bytes(bytes);
    let secs_total = ticks / 10_000_000;
    let millis = ((ticks % 10_000_000) / 10_000) as u16;
    let secs_in_day = (secs_total % 86_400) as i64;
    let days = (secs_total / 86_400) as i64 + days_from_civil(1601, 1, 1);
    let (year, month, day) = civil_from_days(days);
    let hour = (secs_in_day / 3600) as u16;
    let minute = ((secs_in_day % 3600) / 60) as u16;
    let second = (secs_in_day % 60) as u16;
    let dow = ((days + 1) % 7).rem_euclid(7) as u16;
    let mut buf = [0u8; 16];
    buf[0..2].copy_from_slice(&(year as u16).to_le_bytes());
    buf[2..4].copy_from_slice(&(month as u16).to_le_bytes());
    buf[4..6].copy_from_slice(&dow.to_le_bytes());
    buf[6..8].copy_from_slice(&(day as u16).to_le_bytes());
    buf[8..10].copy_from_slice(&hour.to_le_bytes());
    buf[10..12].copy_from_slice(&minute.to_le_bytes());
    buf[12..14].copy_from_slice(&second.to_le_bytes());
    buf[14..16].copy_from_slice(&millis.to_le_bytes());
    ctx.cpu.write_mem(p_st, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}
