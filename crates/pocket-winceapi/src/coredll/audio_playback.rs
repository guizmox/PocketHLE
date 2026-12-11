//! Wave resource playback and the WinCE PlaySound family.

use super::*;

/// `BOOL PlaySoundW(LPCWSTR pszSound, HMODULE hmod, DWORD fdwSound)`.
///
/// WinCE exposes PlaySound as a small WAV convenience API. `pszSound` is
/// either a guest path, an in-image resource name/ID, or NULL (stop). The
/// old implementation returned TRUE without decoding anything, which made
/// every resource-backed effect silently disappear.
pub(super) fn play_sound_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sound, module, flags) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    play_sound_impl(ctx, sound, module, flags, true)
}

pub(super) fn play_sound_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sound, module, flags) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    play_sound_impl(ctx, sound, module, flags, false)
}

pub(super) fn snd_play_sound_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sound, flags) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    play_sound_impl(ctx, sound, 0, flags, true)
}

pub(super) fn snd_play_sound_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (sound, flags) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    play_sound_impl(ctx, sound, 0, flags, false)
}

fn play_sound_impl(
    ctx: &mut CallCtx<'_>,
    sound: u32,
    module: u32,
    flags: u32,
    wide: bool,
) -> Result<DispatchOutcome, KernelError> {
    system_sound::play(ctx, sound, module, flags, wide)
}
