//! WinCE system identity, permissions and device settings queries.

use super::*;

// ---------- generic helpers ----------
pub(crate) fn zero_returning(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(crate) fn one_returning(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}

// Each emulated process has a private address space with a single local slot.
pub(super) const DEFAULT_PROC_PERMISSIONS: u32 = 1;

pub(super) const ERROR_INVALID_HANDLE: u32 = 6;

pub(super) const ERROR_INVALID_PARAMETER: u32 = 87;

pub(super) const ERROR_NOT_SUPPORTED: u32 = 50;

pub(super) const MAXIMUM_SUSPEND_COUNT: u32 = 127;

/// Work area in guest coordinates, excluding the visible PocketPC shell.
/// Physical screen metrics remain unchanged.
pub(super) fn system_parameters_info_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let action = ctx.arg_u32(0)?;
    if matches!(action, 0x101 | 0x102) {
        // CE: uiParam is the capacity in WCHARs, pvParam receives a terminated
        // Unicode string. Never report success with an uninitialised buffer.
        let capacity = ctx.arg_u32(1)?;
        let out = ctx.arg_u32(2)?;
        let (name, fallback) = if action == 0x102 {
            ("OEMInfo", "PocketHLE")
        } else {
            ("PlatformType", "PocketPC")
        };
        let text = match ctx.kernel.registry.value(r"HKLM\System\Platform", name) {
            Some(pocket_kernel::registry::RegistryValue::Sz(value)) => value,
            _ => fallback.to_string(),
        };
        let data: Vec<u8> = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        if capacity < (data.len() / 2) as u32 || !vfs_probe_output(ctx, out, data.len() as u32) {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        ctx.cpu.write_mem(out, &data)?;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if action == 0x30 {
        // SPI_GETWORKAREA
        let out = ctx.arg_u32(2)?;
        if !vfs_probe_output(ctx, out, 16) {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let (w, h) = screen_dims(ctx);
        if let Some(area) = ctx.kernel.native_shell_work_area(w, h) {
            let bytes = area.map(u32::to_le_bytes).concat();
            ctx.cpu.write_mem(out, &bytes)?;
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
        let mut bytes = [0u8; 16];
        let top = if ctx.kernel.pocket_pc_taskbar_visible() {
            pocket_kernel::shell_menu::HEIGHT as u32
        } else {
            0
        };
        let bottom = if ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
            && ctx.kernel.active_shell_bar().is_some()
        {
            pocket_kernel::shell_menu::HEIGHT as u32
        } else {
            0
        };
        bytes[4..8].copy_from_slice(&top.min(h).to_le_bytes());
        bytes[8..12].copy_from_slice(&w.to_le_bytes());
        bytes[12..16].copy_from_slice(&h.saturating_sub(bottom).max(top.min(h)).to_le_bytes());
        ctx.cpu.write_mem(out, &bytes)?;
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    // Never claim to have filled an unsupported output buffer. In particular,
    // the OEM platform version cannot be inferred from the CE kernel version.
    set_thread_error(ctx, ERROR_NOT_SUPPORTED);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn get_system_metrics(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(0)?;
    if matches!(n, 36 | 37) {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::controls::DOUBLE_CLICK_EXTENT,
        ));
    }
    let (w, h) = screen_dims(ctx);
    if ctx.kernel.window_aux.classic.enabled {
        let value = match n {
            0 | 16 | 61 | 78 => w,
            1 | 17 | 62 | 79 => h,
            2 | 3 | 9 | 10 | 20 | 21 => pocket_kernel::windowing::SCROLLBAR as u32,
            4 => pocket_kernel::windowing::CAPTION_HEIGHT as u32,
            5 | 6 => 1,
            7 | 8 => 3,
            11 | 12 => 32,
            15 => pocket_kernel::windowing::MENU_HEIGHT as u32,
            28 | 29 | 34 | 35 => 112,
            // Explorer measures Start labels and icons with SM_CX/CYSMICON
            // (49/50); zero drops the icon column from owner-draw widths.
            30 | 31 | 49 | 50 | 51 | 52 | 53 | 55 => 16,
            32 | 33 | 68 | 69 => 4,
            45 => 2,
            _ => 0,
        };
        return Ok(DispatchOutcome::ReturnedR0(value));
    }
    // SM_CXSCREEN=0 / SM_CYSCREEN=1, and the SM_*FULLSCREEN /
    // SM_CX*MAXIMIZED aliases Pocket PC games use to size a
    // full-screen window. All of them follow the live panel so a
    // rotated display reports landscape metrics.
    let v = match n {
        0 | 16 | 61 | 78 => w, // SM_CXSCREEN, SM_CXFULLSCREEN, SM_CXMAXIMIZED, SM_CXVIRTUALSCREEN
        1 | 17 | 62 | 79 => h, // SM_CYSCREEN, SM_CYFULLSCREEN, SM_CYMAXIMIZED, SM_CYVIRTUALSCREEN
        2 | 3 | 9 | 10 | 20 | 21 => 16,
        _ => 0,
    };
    Ok(DispatchOutcome::ReturnedR0(v))
}

/// `OutputDebugStringW(text)`
///
/// Forward the guest's own debug tracing into our log; it is often the
/// only clue a game gives about what it thinks went wrong.
pub(super) fn output_debug_string_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let text_ptr = ctx.arg_u32(0)?;
    if text_ptr != 0 {
        if let Ok(text) = read_wstr(ctx, text_ptr, 512) {
            let text = String::from_utf16_lossy(&text);
            crate::startup_trace::note(format_args!("Guest debug: {}", text.trim_end()));
            log::debug!("OutputDebugStringW: {}", text.trim_end());
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

const OSVERSIONINFO_HEADER_BYTES: u32 = 5 * 4;

const OSVERSIONINFOW_BYTES: u32 = OSVERSIONINFO_HEADER_BYTES + 128 * 2;

/// `BOOL GetVersionExW(LPOSVERSIONINFOW lpVersionInformation)`.
/// Uses the same device identity as the packed GetVersion query.
pub(super) fn get_version_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut header = [0; 4];
    if !crate::guest_memory::access(ctx, p, header.len() as u32, Prot::READ)? {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu.read_mem_into(p, &mut header)?;
    let cb = u32::from_le_bytes(header);
    let want = match cb {
        // Legacy Pocket PC callers sometimes leave the size uninitialized.
        // Keep their fixed-header response, but validate the entire write below.
        0 => OSVERSIONINFO_HEADER_BYTES,
        1..OSVERSIONINFO_HEADER_BYTES => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        // Retain the shared ANSI and wide compatibility behavior. The CSD
        // string is empty in either encoding, and no extension fields are used.
        _ => cb.min(OSVERSIONINFOW_BYTES),
    };
    if !crate::guest_memory::access(ctx, p, want, Prot::WRITE)? {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut buf = [0u8; OSVERSIONINFOW_BYTES as usize];
    buf[0..4].copy_from_slice(&want.to_le_bytes());
    let (major, minor, build) = ctx.kernel.reported_ce_version();
    buf[4..8].copy_from_slice(&major.to_le_bytes());
    buf[8..12].copy_from_slice(&minor.to_le_bytes());
    buf[12..16].copy_from_slice(&build.to_le_bytes());
    buf[16..20].copy_from_slice(&3u32.to_le_bytes());
    ctx.cpu.write_mem(p, &buf[..want as usize])?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `DWORD GetVersion()` — packed legacy Windows CE form.
pub(super) fn get_version(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (major, minor, build) = ctx.kernel.reported_ce_version();
    Ok(DispatchOutcome::ReturnedR0(
        (build << 16) | (minor << 8) | major,
    ))
}

/// CE 4.2+ EnumDisplayDevices (coredll ordinal 1778), Unicode ABI.
/// https://learn.microsoft.com/en-us/previous-versions/windows/embedded/aa453048(v=msdn.10)
/// NULL enumerates adapters; the returned adapter name enumerates its monitor.
/// The virtual framebuffer has one attached primary adapter and one panel.
/// CE reserves dwFlags (must be zero), unlike newer desktop interface-name flags.
pub(super) fn enum_display_devices(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const SIZE: u32 = 840; // DWORD, WCHAR[32], WCHAR[128], DWORD, WCHAR[128], WCHAR[128]
    let device = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    if flags != 0
        || output == 0
        || output.checked_add(SIZE).is_none()
        || ctx.cpu.read_u32_le(output).ok() != Some(SIZE)
    {
        set_thread_error(ctx, 87); // ERROR_INVALID_PARAMETER
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if index != 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let monitor = if device == 0 {
        false
    } else {
        if device.checked_add(64).is_none() {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let name = match read_wstr(ctx, device, 32) {
            Ok(name) => String::from_utf16_lossy(&name),
            Err(_) => {
                set_thread_error(ctx, 87);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
        };
        if !name.eq_ignore_ascii_case(PRIMARY_DISPLAY_NAME) {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        true
    };
    // Preflight the entire structure before writing, so unmapped tails cannot
    // cause a partial structure write. Build locally to support aliased input.
    if ctx
        .cpu
        .check_guest_access(output, SIZE, Prot::WRITE)
        .is_err()
    {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut bytes = [0u8; SIZE as usize];
    bytes[..4].copy_from_slice(&SIZE.to_le_bytes());
    let (name, description, state) = if monitor {
        ("DISPLAY1\\Monitor0", "PocketHLE display panel", 1u32)
    } else {
        (PRIMARY_DISPLAY_NAME, "PocketHLE display adapter", 1u32 | 4)
    };
    for (offset, capacity, value) in [(4, 32, name), (68, 128, description)] {
        for (index, unit) in value.encode_utf16().take(capacity - 1).enumerate() {
            bytes[offset + index * 2..offset + index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    bytes[324..328].copy_from_slice(&state.to_le_bytes());
    // There is no physical PnP identifier in this virtual display. DeviceID
    // remains empty and the reserved DeviceKey remains zero-filled.
    if ctx.cpu.write_mem(output, &bytes).is_err() {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL EnumDisplaySettings(LPCTSTR device, DWORD iModeNum, DEVMODE *dm)`
///
/// SDL 1.2 (which every Gameloft Windows Mobile title links against)
/// builds its list of legal full-screen modes from this call and then
/// refuses to start with "No video mode large enough for WxH" when the
/// list is empty. We expose exactly one mode — the emulated panel —
/// for `iModeNum == 0` and for `ENUM_CURRENT_SETTINGS`, and report
/// "no more modes" for anything else so the enumeration loop ends.
pub(super) fn enum_display_settings(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Field offsets inside `DEVMODEW`; identical on Windows CE and
    // desktop Win32 up to `dmDisplayFrequency`.
    const DM_FIELDS: u32 = 72;
    const DM_BITSPERPEL: u32 = 168;
    const DM_PELSWIDTH: u32 = 172;
    const DM_PELSHEIGHT: u32 = 176;
    const DM_DISPLAYFLAGS: u32 = 180;
    const DM_DISPLAYFREQUENCY: u32 = 184;
    // DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY
    const FIELDS_MASK: u32 = 0x0004_0000 | 0x0008_0000 | 0x0010_0000 | 0x0040_0000;
    const ENUM_CURRENT_SETTINGS: u32 = 0xFFFF_FFFF;
    const ENUM_REGISTRY_SETTINGS: u32 = 0xFFFF_FFFE;

    let mode_num = ctx.arg_u32(1)?;
    let dm = ctx.arg_u32(2)?;
    if dm == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if !matches!(mode_num, 0 | ENUM_CURRENT_SETTINGS | ENUM_REGISTRY_SETTINGS) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu
        .write_mem(dm + DM_FIELDS, &FIELDS_MASK.to_le_bytes())?;
    ctx.cpu
        .write_mem(dm + DM_BITSPERPEL, &16u32.to_le_bytes())?;
    let (screen_w, screen_h) = (ctx.kernel.framebuffer.width, ctx.kernel.framebuffer.height);
    ctx.cpu
        .write_mem(dm + DM_PELSWIDTH, &screen_w.to_le_bytes())?;
    ctx.cpu
        .write_mem(dm + DM_PELSHEIGHT, &screen_h.to_le_bytes())?;
    ctx.cpu
        .write_mem(dm + DM_DISPLAYFLAGS, &0u32.to_le_bytes())?;
    ctx.cpu
        .write_mem(dm + DM_DISPLAYFREQUENCY, &60u32.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `LONG ChangeDisplaySettingsEx(LPCTSTR device, DEVMODE *dm, HWND, DWORD flags, LPVOID)`
///
/// Landscape Pocket PC games (Sonic Unleashed, Asphalt, most Gameloft
/// titles) ship for a portrait 240x320 panel and rotate the display to
/// 320x240 on startup, then render one landscape 320x240 surface per
/// frame. Returning "success" without actually re-shaping the emulated
/// panel left the game blitting a 320-pixel-wide image into a
/// 240-pixel-wide framebuffer, so a third of every frame was clipped
/// away.
///
/// Three spellings of the request are honoured: an explicit
/// `dmPelsWidth`/`dmPelsHeight` mode, Windows CE's
/// `DM_DISPLAYORIENTATION` (`dmDisplayOrientation` at the *end* of
/// `DEVMODEW`, not the desktop `dmOrientation` printer field), and the
/// CE-only `DM_DISPLAYQUERYORIENTATION` probe that asks which
/// orientations the driver can do before requesting one. Xtrakt sends
/// the probe first and, when the answer is "none", gives up on rotating
/// and draws its landscape layout sideways into the portrait panel.
pub(super) fn change_display_settings_ex(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    const DM_PELSWIDTH_FLAG: u32 = 0x0008_0000;
    const DM_PELSHEIGHT_FLAG: u32 = 0x0010_0000;
    /// CE-only: "rotate to `dmDisplayOrientation`".
    const DM_DISPLAYORIENTATION_FLAG: u32 = 0x0080_0000;
    /// CE-only: "report the rotations you support, do not change mode".
    const DM_DISPLAYQUERYORIENTATION_FLAG: u32 = 0x0100_0000;
    // Offsets inside `DEVMODEW` (see `enum_display_settings`).
    const OFF_FIELDS: u32 = 72;
    const OFF_PELSWIDTH: u32 = 172;
    const OFF_PELSHEIGHT: u32 = 176;
    /// `dmDisplayOrientation`, the last DWORD of CE's 192-byte DEVMODEW.
    const OFF_DISPLAYORIENTATION: u32 = 188;
    /// CE's `DMDO_*` are chosen so a driver can OR them into a
    /// capability mask: 90=1, 180=2, 270=4, with 0 meaning upright.
    const DMDO_0: u32 = 0;
    const DMDO_90: u32 = 1;
    const DMDO_270: u32 = 4;
    /// "Report whether this mode is possible, but do not apply it."
    const CDS_TEST: u32 = 0x0000_0002;
    /// Refuse absurd modes; a bad DEVMODE would otherwise allocate
    /// gigabytes for the panel.
    const MAX_EDGE: u32 = 2048;

    let dm = ctx.arg_u32(1)?;
    if dm == 0 {
        // NULL DEVMODE means "return to the default mode".
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let fields = read_u32(ctx, dm + OFF_FIELDS)?;
    let flags = ctx.arg_u32(3)?;
    let (cur_w, cur_h) = (ctx.kernel.framebuffer.width, ctx.kernel.framebuffer.height);

    if fields & DM_DISPLAYQUERYORIENTATION_FLAG != 0 {
        // We can present any rotation, because rotating is only a
        // matter of what shape we hand the guest — it draws in the
        // rotated coordinate system itself.
        let caps = (DMDO_90 | 2 | DMDO_270).to_le_bytes();
        ctx.cpu.write_mem(dm + OFF_DISPLAYORIENTATION, &caps)?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    // `CDS_TEST` with `DM_DISPLAYORIENTATION` is a read, not a write:
    // the driver reports the orientation currently in effect and
    // changes nothing. Xtrakt uses it to decide whether it needs to
    // un-rotate the panel before drawing, so answering with the
    // capability mask left over from the probe above would send it
    // chasing a rotation that never happened.
    if fields & DM_DISPLAYORIENTATION_FLAG != 0 && flags & CDS_TEST != 0 {
        // The emulated panel is never rotated out from under the guest.
        ctx.cpu
            .write_mem(dm + OFF_DISPLAYORIENTATION, &DMDO_0.to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }

    let mut want: Option<(u32, u32)> = None;

    if fields & (DM_PELSWIDTH_FLAG | DM_PELSHEIGHT_FLAG) != 0 {
        let w = read_u32(ctx, dm + OFF_PELSWIDTH)?;
        let h = read_u32(ctx, dm + OFF_PELSHEIGHT)?;
        if (1..=MAX_EDGE).contains(&w) && (1..=MAX_EDGE).contains(&h) {
            want = Some((w, h));
        }
    }
    if want.is_none() && fields & DM_DISPLAYORIENTATION_FLAG != 0 {
        let orientation = read_u32(ctx, dm + OFF_DISPLAYORIENTATION)?;
        let landscape = matches!(orientation, DMDO_90 | DMDO_270);
        let (long_edge, short_edge) = if cur_w >= cur_h {
            (cur_w, cur_h)
        } else {
            (cur_h, cur_w)
        };
        want = Some(if landscape {
            (long_edge, short_edge)
        } else {
            (short_edge, long_edge)
        });
    }

    if let Some((w, h)) = want {
        if (w, h) != (cur_w, cur_h) {
            log::info!("ChangeDisplaySettingsEx: panel {cur_w}x{cur_h} -> {w}x{h}");
            ctx.kernel.framebuffer.resize(w, h);
        }
    }
    // DISP_CHANGE_SUCCESSFUL
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `HKL GetKeyboardLayout(DWORD)` / `HKL LoadKeyboardLayoutW(...)`.
/// Any non-zero HKL means "US English keyboard" as far as the guest is
/// concerned; returning 0 made SDL treat the keyboard as absent.
pub(super) fn keyboard_layout(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0x0409_0409))
}

/// `int GetKeyboardLayoutNameW(LPWSTR name)` — the 8-hex-digit KLID of
/// the US layout.
pub(super) fn get_keyboard_layout_name_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    if dst == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    write_wide_str(ctx.cpu, dst, 9, "00000409")?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// US-English locale id (`0x0409`) for the `GetUser*Language` family.
pub(super) fn en_us_lang_id(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(nls::DEFAULT_LOCALE))
}

// ---------- CRT random ----------
pub(super) fn rand_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Microsoft CRT sequence: expose bits 16..30, not the LCG's low bits.
    // Low bits alternate parity, so successive rand() % 2 calls can select
    // the same direction forever (Chix retries blocked movement this way).
    let next = ctx
        .kernel
        .random_seed
        .wrapping_mul(214013)
        .wrapping_add(2531011);
    ctx.kernel.random_seed = next;
    Ok(DispatchOutcome::ReturnedR0((next >> 16) & 0x7FFF))
}

pub(super) fn srand_handler(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let requested = ctx.arg_u32(0)?;
    ctx.kernel.random_seed = match ctx
        .kernel
        .registry
        .value(r"HKLM\System\PocketHLE\Compatibility", "CrtSrandSeed")
    {
        Some(pocket_kernel::registry::RegistryValue::Dword(seed)) => seed,
        _ => requested,
    };
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn is_processor_feature_present(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    const PF_ARM_V4: u32 = 0x8000_0001;
    const PF_ARM_THUMB: u32 = 0x8000_0005;
    let feature = ctx.arg_u32(0)?;
    let supported =
        ctx.cpu.arch() == pocket_cpu::Arch::Arm && matches!(feature, PF_ARM_V4 | PF_ARM_THUMB);
    Ok(DispatchOutcome::ReturnedR0(u32::from(supported)))
}

pub(super) fn flush_instruction_cache(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let process = ctx.arg_u32(0)?;
    let base = ctx.arg_u32(1)?;
    let size = ctx.arg_u32(2)?;
    if !matches!(
        handle_object(ctx.kernel, process),
        Some(HandleObject::CurrentProcess)
    ) {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if base != 0 && u64::from(base) + u64::from(size) > (1u64 << 32) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    ctx.cpu
        .flush_instruction_cache((base != 0).then_some((base, size)))?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `GetSystemInfo(LPSYSTEM_INFO)`.
///
/// `SYSTEM_INFO` has no `dwLength` — the first member is the union
/// `{ DWORD dwOemId; WORD wProcessorArchitecture, wReserved; }`. Laying
/// it out as if a length came first shifts every later field by four
/// bytes, which leaves `dwAllocationGranularity` reading as zero.
/// Allocators size their pools by rounding up to that granularity, so a
/// zero makes the round-up collapse to nothing and the pool base ends up
/// a small integer — the guest then writes through it and faults on a
/// near-null address rather than reporting out of memory.
pub(super) fn get_system_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p != 0 {
        // WinCE SYSTEM_INFO (WinBase.h) and PROCESSOR_* (WinNT.h).
        // Both MIPS PE targets run on the same virtual MIPS32 processor.
        let (architecture, processor_type, level): (u16, u32, u16) = match ctx.cpu.arch() {
            pocket_cpu::Arch::Mips => (1, 4000, 4), // PROCESSOR_MIPS_R4000
            pocket_cpu::Arch::Arm => {
                let (kind, level) = ctx
                    .kernel
                    .pocketpc_processor
                    .as_deref()
                    .map_or((2577, 4), |p| (p.processor_type, p.revision));
                (5, kind, level)
            }
        };
        let mut data = [0u8; 36];
        data[0..2].copy_from_slice(&architecture.to_le_bytes());
        data[4..8].copy_from_slice(&4096u32.to_le_bytes()); // dwPageSize
        data[8..12].copy_from_slice(&SLOT_ALIAS_BASE.to_le_bytes()); // lpMinimumApplicationAddress
        data[12..16].copy_from_slice(&0x7fff_ffffu32.to_le_bytes()); // user VA includes shared CE mapping arenas
        data[16..20].copy_from_slice(&1u32.to_le_bytes()); // dwActiveProcessorMask
        data[20..24].copy_from_slice(&1u32.to_le_bytes()); // dwNumberOfProcessors
        data[24..28].copy_from_slice(&processor_type.to_le_bytes());
        // dwAllocationGranularity: WinCE reserves virtual memory in 64K
        // blocks, and guests use this to size their own pools.
        data[28..32].copy_from_slice(&65536u32.to_le_bytes());
        data[32..34].copy_from_slice(&level.to_le_bytes()); // wProcessorLevel
        ctx.cpu.write_mem(p, &data)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

// ---------- Random extras ----------

/// `DWORD CeGetRandomSeed(void)` — undocumented WinCE export
/// (ordinal 1443 in older coredlls) used by a handful of games as
/// a PRNG seed source.
pub(super) fn ce_get_random_seed(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEED: AtomicU32 = AtomicU32::new(0xC0DE_F00D);
    let prev = SEED.load(Ordering::Relaxed);
    let next = prev.wrapping_mul(1103515245).wrapping_add(12345);
    SEED.store(next, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u32)
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(next ^ now))
}

pub(super) fn get_keyboard_layout_list(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let count = ctx.arg_u32(0)? as i32;
    if count < 0 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if count != 0 {
        let out = ctx.arg_u32(1)?;
        if !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        ctx.cpu.write_mem(out, &0x0409_0409u32.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// WinCE CacheRangeFlush operates on the current process. The emulator's
/// data accesses are coherent, but dynamically written code needs a TB flush.
pub(super) fn cache_range_flush(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const CACHE_SYNC_INSTRUCTIONS: u32 = 2;
    let base = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    if ctx.arg_u32(2)? & CACHE_SYNC_INSTRUCTIONS != 0 {
        let range =
            (base != 0 && size != 0 && base.checked_add(size).is_some()).then_some((base, size));
        ctx.cpu.flush_instruction_cache(range)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(all(test, feature = "unicorn-tests"))]
#[test]
fn cache_range_flush_refreshes_translated_arm_code() {
    use pocket_cpu::{unicorn::UnicornCpu, Cpu, Prot, StopReason};
    let mut cpu = UnicornCpu::new().unwrap();
    cpu.map_region(0x1000, 0x1000, Prot::ALL).unwrap();
    cpu.add_code_hook(0x1004).unwrap();
    let mut kernel = super::tests::fresh_kernel();
    let thunk = super::tests::thunk_at(0x70001000);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (value, base, size, flags) in [(1u32, 0, 0, 0), (2, 0x1000, 4, 2), (3, 0, 0, 30)] {
        ctx.cpu
            .write_mem(0x1000, &(0xe3a00000 | value).to_le_bytes())
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R0, base).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, size).unwrap();
        ctx.cpu.write_reg(ArmReg::R2, flags).unwrap();
        assert_eq!(
            cache_range_flush(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            ctx.cpu.run_until_hook(0x1000, 32).unwrap(),
            StopReason::Hook(0x1004)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), value);
    }
}
