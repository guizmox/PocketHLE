use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError, SYNTHETIC_FRAMEBUFFER_BASE};

use crate::{CallCtx, WinCeDispatcher};

const FAKE_DDRAW: u32 = 0xDEAD_DD01;
const FAKE_SURFACE: u32 = 0xDEAD_DD02;
const FAKE_PALETTE: u32 = 0xDEAD_DD03;
const FAKE_MODULE_HANDLE: u32 = 0x1000_0003;

const DDERR_INVALIDPARAMS: u32 = 0x8007_0057;
const DDERR_OUTOFMEMORY: u32 = 0x8007_000e;
const DDERR_NOTFOUND: u32 = 0x8876_00ff;
const E_NOINTERFACE: u32 = 0x8000_4002;
const DDSD_BACKBUFFERCOUNT: u32 = 0x20;
const CE_BACKBUFFER: u32 = 0x02;
const CE_FLIP: u32 = 0x04;
const CE_PRIMARY: u32 = 0x40;
const CE_PRIMARY_FLIP: u32 = CE_PRIMARY | CE_FLIP;
const DDSCAPS_BACKBUFFER: u32 = 0x4;
const DDSCAPS_COMPLEX: u32 = 0x8;
const DDSCAPS_FLIP: u32 = 0x10;
const DDSCAPS_PRIMARYSURFACE: u32 = 0x200;
const PRIMARY_FLIP_CAPS: u32 = DDSCAPS_PRIMARYSURFACE | DDSCAPS_COMPLEX | DDSCAPS_FLIP;

/// `sizeof(DDSURFACEDESC)` as Windows CE declares it — 108 bytes, not the
/// desktop 124. The two headers disagree about the struct as well as the
/// vtables; see [`surface_desc_bytes`].
const DDSURFACEDESC_SIZE: u32 = 108;

/// `IDirectDraw`, in the order Windows CE's `ddraw.h` declares it.
///
/// Windows CE's DirectDraw is *not* desktop DirectDraw with a few methods
/// stubbed out. The methods it does not implement are absent from the
/// vtable entirely, so every slot after the first gap shifts down, and a
/// guest calling by slot lands on a different function than the desktop
/// header says. Against the Windows Mobile 5.0 SDK header, CE drops
/// `Compact`, `DuplicateSurface` and `Initialize`, and appends five
/// methods after `WaitForVerticalBlank`.
///
/// Digital Chocolate's Tower Bloxx is what this cost. With the desktop
/// order its `CreateClipper` (CE slot 3) ran `Compact`, so the clipper
/// out-parameter was never written; the game then called
/// `clipper->lpVtbl->SetHWnd` on a NULL pointer and died at
/// `pc=0x00088d58` before its first frame. `CreateSurface` (CE slot 5)
/// ran `CreatePalette` and `SetCooperativeLevel` (CE slot 17) ran
/// `GetVerticalBlankStatus` in the same run.
const DDRAW_METHODS: [&str; 25] = [
    "ddraw_qi",
    "ddraw_add_ref",
    "ddraw_release",
    "ddraw_create_clipper",
    "ddraw_create_palette",
    "ddraw_create_surface",
    "ddraw_enum_display_modes",
    "ddraw_enum_surfaces",
    "ddraw_flip_to_gdi",
    "ddraw_get_caps",
    "ddraw_get_display_mode",
    "ddraw_get_fourcc_codes",
    "ddraw_get_gdi_surface",
    "ddraw_get_monitor_frequency",
    "ddraw_get_scan_line",
    "ddraw_get_vertical_blank_status",
    "ddraw_restore_display_mode",
    "ddraw_set_cooperative_level",
    "ddraw_set_display_mode",
    "ddraw_wait_for_vertical_blank",
    "ddraw_get_available_vid_mem",
    "ddraw_get_surface_from_dc",
    "ddraw_restore_all_surfaces",
    "ddraw_test_cooperative_level",
    "ddraw_get_device_identifier",
];

// Older CE DXPAK applications (including SkyStriker) explicitly query
// IDirectDraw4. Its retained slots must not be collapsed into the newer
// Windows Mobile IDirectDraw table above: SetCooperativeLevel is slot 20,
// not 17, and CreateSurface is slot 6, not 5.
const IID_DDRAW4: [u8; 16] = [
    0x9a, 0x50, 0x59, 0x9c, 0xbd, 0x39, 0xd1, 0x11, 0x8c, 0x4a, 0x00, 0xc0, 0x4f, 0xd9, 0x30, 0xc5,
];
const IID_SURFACE4: [u8; 16] = [
    0x30, 0x86, 0x2b, 0x0b, 0x35, 0xad, 0xd0, 0x11, 0x8e, 0xa6, 0x00, 0x60, 0x97, 0x97, 0xea, 0x5b,
];
const IID_SURFACE_CE: [u8; 16] = [
    0xe4, 0x83, 0x0e, 0x0b, 0x7f, 0xf3, 0xd2, 0x11, 0x8b, 0x15, 0x00, 0xc0, 0x4f, 0x68, 0x92, 0x92,
];
const DDRAW4_METHODS: [&str; 28] = [
    "ddraw_qi",
    "ddraw_add_ref",
    "ddraw_release",
    "ddraw_compact",
    "ddraw_create_clipper",
    "ddraw_create_palette",
    "ddraw4_create_surface",
    "ddraw_duplicate_surface",
    "ddraw_enum_display_modes",
    "ddraw_enum_surfaces",
    "ddraw_flip_to_gdi",
    "ddraw_get_caps",
    "ddraw_get_display_mode",
    "ddraw_get_fourcc_codes",
    "ddraw_get_gdi_surface",
    "ddraw_get_monitor_frequency",
    "ddraw_get_scan_line",
    "ddraw_get_vertical_blank_status",
    "ddraw_initialize",
    "ddraw_restore_display_mode",
    "ddraw_set_cooperative_level",
    "ddraw_set_display_mode",
    "ddraw_wait_for_vertical_blank",
    "ddraw_get_available_vid_mem",
    "ddraw_get_surface_from_dc",
    "ddraw_restore_all_surfaces",
    "ddraw_test_cooperative_level",
    "ddraw_get_device_identifier",
];
const SURFACE4_METHODS: [&str; 45] = [
    "surface_qi",
    "surface_add_ref",
    "surface_release",
    "surface_add_attached",
    "surface_add_overlay_dirty",
    "surface_blt",
    "surface_blt_batch",
    "surface_blt_fast",
    "surface_delete_attached",
    "surface_enum_attached",
    "surface_enum_overlay",
    "surface_flip",
    "surface_get_attached",
    "surface_get_blt_status",
    "surface_get_caps",
    "surface_get_clipper",
    "surface_get_color_key",
    "surface_get_dc",
    "surface_get_flip_status",
    "surface_get_overlay_position",
    "surface_get_palette",
    "surface_get_pixel_format",
    "surface_get_surface_desc",
    "surface_initialize",
    "surface_is_lost",
    "surface_lock",
    "surface_release_dc",
    "surface_restore",
    "surface_set_clipper",
    "surface_set_color_key",
    "surface_set_overlay_position",
    "surface_set_palette",
    "surface_unlock",
    "surface_update_overlay",
    "surface_update_overlay_display",
    "surface_update_overlay_z_order",
    "surface_get_dd_interface",
    "surface_page_lock",
    "surface_page_unlock",
    "surface_set_surface_desc",
    "surface_set_private_data",
    "surface_get_private_data",
    "surface_free_private_data",
    "surface_get_uniqueness_value",
    "surface_change_uniqueness_value",
];

fn requested_iid(ctx: &mut CallCtx<'_>) -> Result<[u8; 16], KernelError> {
    let ptr = ctx.arg_u32(1)?;
    let mut iid = [0u8; 16];
    ctx.cpu.read_mem_into(ptr, &mut iid)?;
    Ok(iid)
}

/// `IDirectDrawPalette` on Windows CE — `Initialize` is absent, because CE
/// DirectDraw has no `CoCreateInstance` path for an interface to be
/// initialized after the fact.
const PALETTE_METHODS: [&str; 6] = [
    "palette_qi",
    "palette_add_ref",
    "palette_release",
    "palette_get_caps",
    "palette_get_entries",
    "palette_set_entries",
];

/// `IDirectDrawClipper` on Windows CE — again without `Initialize`, which
/// puts `SetHWnd` at slot 7 rather than the desktop's slot 8.
const CLIPPER_METHODS: [&str; 8] = [
    "clipper_qi",
    "clipper_add_ref",
    "clipper_release",
    "clipper_get_clip_list",
    "clipper_get_hwnd",
    "clipper_is_clip_list_changed",
    "clipper_set_clip_list",
    "clipper_set_hwnd",
];

/// `IDirectDrawSurface` on Windows CE.
///
/// CE drops `AddAttachedSurface`, `BltBatch`, `BltFast`,
/// `DeleteAttachedSurface`, `GetAttachedSurface`, `Initialize` and
/// `UpdateOverlayDisplay`, and appends `GetDDInterface` and `AlphaBlt`.
/// The shift matters most for `Lock` (CE slot 19, desktop 25) and
/// `Unlock` (CE slot 26, desktop 32) — the two calls that actually move
/// pixels, and therefore the reason a mis-ordered table renders nothing
/// at all rather than rendering something wrong.
const SURFACE_METHODS: [&str; 31] = [
    "surface_qi",
    "surface_add_ref",
    "surface_release",
    "surface_add_overlay_dirty",
    "surface_blt",
    "surface_enum_attached",
    "surface_enum_overlay",
    "surface_flip",
    "surface_get_blt_status",
    "surface_get_caps",
    "surface_get_clipper",
    "surface_get_color_key",
    "surface_get_dc",
    "surface_get_flip_status",
    "surface_get_overlay_position",
    "surface_get_palette",
    "surface_get_pixel_format",
    "surface_get_surface_desc",
    "surface_is_lost",
    "surface_lock",
    "surface_release_dc",
    "surface_restore",
    "surface_set_clipper",
    "surface_set_color_key",
    "surface_set_overlay_position",
    "surface_set_palette",
    "surface_unlock",
    "surface_update_overlay",
    "surface_update_overlay_z_order",
    "surface_get_dd_interface",
    "surface_alpha_blt",
];

// The CE Surface5 IID is used by both the compact Mobile header and
// the older DXPAK header (Surface4 slots plus AlphaBlt). Keep the compact
// view until its first unambiguous legacy Lock selects the retained slots.
const SURFACE5_METHODS: [&str; 46] = {
    let mut names = ["surface_alpha_blt"; 46];
    let mut i = 0;
    while i < SURFACE4_METHODS.len() {
        names[i] = SURFACE4_METHODS[i];
        i += 1;
    }
    names
};
const SURFACE_COMPAT_METHODS: [&str; 46] = {
    let mut names = SURFACE5_METHODS;
    let mut i = 0;
    while i < SURFACE_METHODS.len() {
        names[i] = SURFACE_METHODS[i];
        i += 1;
    }
    names[25] = "surface_ce_palette_or_legacy_lock";
    names[7] = "surface_ce_flip_or_legacy_blt_fast";
    names
};

pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler("ddraw.dll", "DirectDrawCreate", direct_draw_create);
    d.register_handler("coredll.dll", "DirectDrawCreate", direct_draw_create);
    for name in DDRAW_METHODS
        .iter()
        .chain(DDRAW4_METHODS.iter())
        .chain(SURFACE4_METHODS.iter())
        .chain(PALETTE_METHODS.iter())
        .chain(CLIPPER_METHODS.iter())
        .chain(SURFACE_METHODS.iter())
        .chain(SURFACE_COMPAT_METHODS.iter())
    {
        let handler: crate::Handler = match *name {
            "ddraw_qi" => ddraw_qi,
            "ddraw_add_ref" => add_ref,
            "ddraw_release" => ddraw_release,
            "ddraw_create_surface" => ddraw_create_surface,
            "ddraw4_create_surface" => ddraw4_create_surface,
            "ddraw_flip_to_gdi" => ddraw_flip_to_gdi_or_create_surface,
            "ddraw_create_palette" => ddraw_create_palette,
            "ddraw_create_clipper" => ddraw_create_clipper,
            "ddraw_set_cooperative_level" => ddraw_set_cooperative_level,
            "ddraw_get_caps" => ddraw_get_caps,
            "ddraw_get_fourcc_codes" => |ctx| return_word(ctx, 0),
            "ddraw_get_device_identifier" => unsupported_ddraw,
            "ddraw_get_monitor_frequency" => |ctx| return_word(ctx, 60),
            "ddraw_restore_display_mode"
            | "ddraw_restore_all_surfaces"
            | "ddraw_test_cooperative_level"
            | "ddraw_set_display_mode" => ddraw_ok,
            "ddraw_get_display_mode" => ddraw_get_display_mode,
            "ddraw_wait_for_vertical_blank" => ddraw_wait_for_vertical_blank,
            "ddraw_get_vertical_blank_status" => ddraw_get_vertical_blank_status,
            "ddraw_get_scan_line" => ddraw_get_scan_line,
            "ddraw_enum_surfaces" => ddraw_enum_surfaces,
            "ddraw_enum_display_modes" => ddraw_enum_display_modes,
            "ddraw_get_gdi_surface" => ddraw_get_gdi_surface,
            "ddraw_get_surface_from_dc" => ddraw_get_surface_from_dc,
            "ddraw_get_available_vid_mem" => ddraw_get_available_vid_mem,
            "palette_qi" => palette_qi,
            "palette_add_ref" => add_ref,
            "palette_release" => release,
            "palette_get_caps" => palette_caps,
            "palette_get_entries" => |ctx| palette_entries(ctx, false),
            "palette_set_entries" => |ctx| palette_entries(ctx, true),
            "clipper_qi" => clipper_qi,
            "clipper_add_ref" => add_ref,
            "clipper_release" => release,
            "clipper_set_hwnd" => clipper_set_hwnd,
            "clipper_get_hwnd" => clipper_get_hwnd,
            "clipper_is_clip_list_changed" => |ctx| return_word(ctx, 0),
            "clipper_get_clip_list" | "clipper_set_clip_list" => unsupported_ddraw,
            "surface_qi" => surface_qi,
            "surface_add_ref" => surface_add_ref,
            "surface_enum_attached" => surface_enum_attached,
            "surface_get_attached" => surface_get_attached,
            "surface_release" => surface_release,
            "surface_update_overlay" => surface_update_overlay,
            "surface_get_overlay_position" => surface_get_overlay_position,
            "surface_set_overlay_position" => surface_set_overlay_position,
            "surface_blt" | "surface_alpha_blt" => surface_blt,
            "surface_blt_fast" => surface_blt_fast,
            "surface_ce_flip_or_legacy_blt_fast" => surface_ce_flip_or_legacy_blt_fast,
            "surface_get_blt_status" | "surface_get_flip_status" => surface_status,
            "surface_get_pixel_format" => surface_get_pixel_format,
            "surface_get_color_key" => surface_get_color_key,
            "surface_get_surface_desc" => surface_desc,
            "surface_get_dc" => surface_get_dc,
            "surface_release_dc" => surface_release_dc,
            "surface_is_lost" => surface_is_lost,
            "surface_lock" => surface_lock,
            "surface_ce_palette_or_legacy_lock" => surface_ce_palette_or_legacy_lock,
            "surface_unlock" => surface_unlock,
            "surface_flip" => surface_flip,
            "surface_get_dd_interface" => surface_get_dd_interface,
            _ if name.starts_with("surface_") => surface_ok,
            _ => ddraw_ok,
        };
        d.register_handler("coredll.dll", name, handler);
    }
}

fn dynamic_address(ctx: &CallCtx<'_>, name: &str) -> u32 {
    ctx.kernel
        .dynamic_exports
        .get(&FAKE_MODULE_HANDLE)
        .and_then(|m| m.get(name).copied())
        .or_else(|| {
            ctx.kernel
                .dynamic_exports
                .get(&0x1000_0000)
                .and_then(|m| m.get(name).copied())
        })
        .unwrap_or(0)
}

// Distinguish the compact and retained COM layouts without adding
// host-side object state or changing the snapshot representation.
fn has_method(ctx: &mut CallCtx<'_>, object: u32, slot: u32, name: &str) -> bool {
    let target = dynamic_address(ctx, name);
    target != 0
        && ctx
            .cpu
            .read_u32_le(object)
            .ok()
            .and_then(|table| table.checked_add(slot * 4))
            .and_then(|entry| ctx.cpu.read_u32_le(entry).ok())
            == Some(target)
}

fn write_vtable(ctx: &mut CallCtx<'_>, ptr: u32, names: &[&str]) -> Result<(), KernelError> {
    for (i, name) in names.iter().enumerate() {
        let address = dynamic_address(ctx, name);
        log::debug!("DirectDraw vtable[{i}] {name} -> 0x{address:08x}");
        ctx.cpu
            .write_mem(ptr + i as u32 * 4, &address.to_le_bytes())?;
    }
    Ok(())
}

fn alloc_object(ctx: &mut CallCtx<'_>, vtable: &[&str], tag: u32) -> Result<u32, KernelError> {
    alloc_object_with(ctx, vtable, tag, &[])
}

/// COM objects here are `[vtable_ptr, ..private words]` in guest heap.
///
/// A surface keeps its own geometry and pixel pointer in those private
/// words, which is what lets `Blt` be a real copy between two distinct
/// surfaces rather than a no-op — see [`SurfaceRecord`].
fn alloc_object_with(
    ctx: &mut CallCtx<'_>,
    vtable: &[&str],
    tag: u32,
    private: &[u32],
) -> Result<u32, KernelError> {
    let table = ctx.kernel.heap.alloc(vtable.len() as u32 * 4).unwrap_or(0);
    let object = ctx
        .kernel
        .heap
        .alloc(4 + private.len() as u32 * 4)
        .unwrap_or(0);
    if table == 0 || object == 0 {
        if table != 0 {
            ctx.kernel.heap.free(table);
        }
        if object != 0 {
            ctx.kernel.heap.free(object);
        }
        return Ok(0);
    }
    let initialized = (|| {
        write_vtable(ctx, table, vtable)?;
        ctx.cpu.write_mem(object, &table.to_le_bytes())?;
        for (i, word) in private.iter().enumerate() {
            ctx.cpu
                .write_mem(object + 4 + i as u32 * 4, &word.to_le_bytes())?;
        }
        Ok::<(), KernelError>(())
    })();
    if let Err(error) = initialized {
        ctx.kernel.heap.free(object);
        ctx.kernel.heap.free(table);
        return Err(error);
    }
    log::debug!("allocated DirectDraw object {tag:#x} at {object:#x}");
    Ok(object)
}

/// Marks a surface object as ours, so a `Blt` that is handed a pointer
/// from somewhere else falls back instead of reading garbage geometry.
const SURFACE_MAGIC: u32 = 0x5048_5346;

// Compact and retained flip chains share the same private state. Each member
// is a real reference-counted surface. Guest-heap state is snapshotted
// with its vtable and pixels, and the front holds one reference to the back.
const FLIP_SURFACE_MAGIC: u32 = 0x5048_5343;
const SURFACE_REFCOUNT: u32 = 28;
const SURFACE_BACKBUFFER: u32 = 32;

fn flip_surface(ctx: &mut CallCtx<'_>, object: u32) -> bool {
    object
        .checked_add(4)
        .is_some_and(|tag| object != 0 && ctx.cpu.read_u32_le(tag).ok() == Some(FLIP_SURFACE_MAGIC))
}

fn flip_backbuffer(ctx: &mut CallCtx<'_>, object: u32) -> Option<u32> {
    flip_surface(ctx, object)
        .then(|| ctx.cpu.read_u32_le(object + SURFACE_BACKBUFFER).ok())
        .flatten()
        .filter(|&back| back != 0)
}

/// What a surface object carries past its vtable pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceRecord {
    pixels: u32,
    width: u32,
    height: u32,
    pitch: u32,
    primary: bool,
}

impl SurfaceRecord {
    fn private_words(&self) -> [u32; 6] {
        [
            SURFACE_MAGIC,
            self.pixels,
            self.width,
            self.height,
            self.pitch,
            u32::from(self.primary),
        ]
    }
}

fn surface_record(ctx: &mut CallCtx<'_>, object: u32) -> Option<SurfaceRecord> {
    if object == 0 {
        return None;
    }
    let word = |ctx: &mut CallCtx<'_>, i: u32| ctx.cpu.read_u32_le(object + 4 + i * 4).ok();
    if !matches!(word(ctx, 0)?, SURFACE_MAGIC | FLIP_SURFACE_MAGIC) {
        return None;
    }
    Some(SurfaceRecord {
        pixels: word(ctx, 1)?,
        width: word(ctx, 2)?,
        height: word(ctx, 3)?,
        pitch: word(ctx, 4)?,
        primary: word(ctx, 5)? != 0,
    })
}

fn this_surface(ctx: &mut CallCtx<'_>) -> Result<Option<SurfaceRecord>, KernelError> {
    let object = ctx.arg_u32(0)?;
    Ok(surface_record(ctx, object))
}

/// The panel itself, for surfaces we could not give private storage to.
fn panel_record(ctx: &CallCtx<'_>) -> SurfaceRecord {
    SurfaceRecord {
        pixels: SYNTHETIC_FRAMEBUFFER_BASE,
        width: ctx.kernel.framebuffer.width,
        height: ctx.kernel.framebuffer.height,
        pitch: ctx.kernel.framebuffer.stride_bytes(),
        primary: true,
    }
}

fn direct_draw_create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    let object = alloc_object(ctx, &DDRAW_METHODS, FAKE_DDRAW)?;
    if out != 0 {
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if object != 0 {
        0
    } else {
        0x8000_4005
    }))
}

fn ddraw_create_clipper(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4003));
    }
    let object = alloc_object_with(ctx, &CLIPPER_METHODS, 0xDEAD_DD04, &[CLIP_TAG, 0])?;
    if out != 0 {
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if object != 0 {
        0
    } else {
        0x8000_4005
    }))
}

fn ddraw_qi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if out != 0 {
        let object = if requested_iid(ctx)? == IID_DDRAW4 {
            alloc_object(ctx, &DDRAW4_METHODS, FAKE_DDRAW)?
        } else {
            ctx.arg_u32(0)?
        };
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
        if object == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0x8000_000e));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_create_palette(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    let source = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    if !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4003));
    }
    let Some((count, stride)) = palette_shape(flags) else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    let len = count * stride;
    let mut words = vec![PAL_TAG, flags];
    if source == 0 {
        words.resize(2 + len.div_ceil(4) as usize, 0);
    } else {
        if !crate::guest_memory::access(ctx, source, len, Prot::READ)? {
            return Ok(DispatchOutcome::ReturnedR0(0x8000_4003));
        }
        let mut bytes = ctx.cpu.read_mem(source, len)?;
        bytes.resize(len.div_ceil(4) as usize * 4, 0);
        words.extend(
            bytes
                .chunks_exact(4)
                .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])),
        );
    }
    let object = alloc_object_with(ctx, &PALETTE_METHODS, FAKE_PALETTE, &words)?;
    if out != 0 {
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if object != 0 {
        0
    } else {
        0x8000_4005
    }))
}

/// `SetCooperativeLevel` is where a Windows CE game announces it is about
/// to draw, and CE has no `Initialize` slot to do it in instead, so this
/// is the point the synthetic framebuffer has to exist by.
fn ddraw_set_cooperative_level(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const DDSCL_FULLSCREEN: u32 = 0x0000_0001;
    ensure_framebuffer(ctx)?;
    let object = ctx.arg_u32(0)?;
    let hwnd = ctx.arg_u32(1)?;
    if hwnd != 0 && ctx.arg_u32(2)? & DDSCL_FULLSCREEN != 0 {
        ctx.kernel.framebuffer.directdraw.fullscreen_owner = Some((object, hwnd));
    } else {
        clear_fullscreen_owner(ctx, object);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn clear_fullscreen_owner(ctx: &mut CallCtx<'_>, object: u32) {
    let owner = &mut ctx.kernel.framebuffer.directdraw.fullscreen_owner;
    if owner.is_some_and(|(current, _)| current == object) {
        *owner = None;
    }
}

fn ddraw_release(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    clear_fullscreen_owner(ctx, object);
    release(ctx)
}

fn create_surface_at(ctx: &mut CallCtx<'_>, out: u32) -> Result<DispatchOutcome, KernelError> {
    create_surface_described(ctx, out, panel_record(ctx))
}

fn create_surface_described(
    ctx: &mut CallCtx<'_>,
    out: u32,
    record: SurfaceRecord,
) -> Result<DispatchOutcome, KernelError> {
    ensure_framebuffer(ctx)?;
    let object = alloc_object_with(ctx, &SURFACE_METHODS, FAKE_SURFACE, &record.private_words())?;
    if object == 0 && !record.primary {
        ctx.kernel.heap.free(record.pixels);
    }
    if out != 0 {
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(if object != 0 {
        0
    } else {
        0x8007_000e
    }))
}

/// Read the `DDSURFACEDESC` a game passed to `CreateSurface` and give the
/// surface storage of its own.
///
/// Handing every surface the panel's own mapping made `Blt` a no-op that
/// happened to look right: a game drawing into its back buffer was really
/// drawing on the screen. Tower Bloxx shows why that is not enough — it
/// clears the back buffer with a `DDBLT_COLORFILL` every frame and only
/// then draws, so with one shared buffer the clear wiped the picture and
/// the present put nothing back, and the frame counter stopped at 1.
fn surface_from_desc(ctx: &mut CallCtx<'_>, desc: u32) -> Result<SurfaceRecord, u32> {
    let panel = panel_record(ctx);
    if desc == 0 {
        return Ok(panel);
    }
    let word = |ctx: &mut CallCtx<'_>, offset: u32| ctx.cpu.read_u32_le(desc + offset).unwrap_or(0);
    let size = word(ctx, 0);
    if !matches!(size, DDSURFACEDESC_SIZE | 124) {
        return Ok(panel);
    }
    let flags = word(ctx, 4);
    let caps = if flags & 0x0000_0001 != 0 {
        word(ctx, if size == 124 { 104 } else { 100 })
    } else {
        0
    };
    let primary_cap = if size == 124 {
        0x0000_0200
    } else {
        0x0000_0040
    };
    if caps & primary_cap != 0 {
        // DDSCAPS_PRIMARYSURFACE
        return Ok(panel);
    }
    let width = if flags & 0x0000_0004 != 0 {
        word(ctx, 12)
    } else {
        panel.width
    };
    let height = if flags & 0x0000_0002 != 0 {
        word(ctx, 8)
    } else {
        panel.height
    };
    if width == 0 || height == 0 {
        return Ok(panel);
    }
    let pitch = width.checked_mul(2).ok_or(0x8007_0057u32)?;
    let bytes = pitch.checked_mul(height).ok_or(0x8007_0057u32)?;
    match ctx.kernel.heap.alloc(bytes) {
        Some(pixels) if pixels != 0 => Ok(SurfaceRecord {
            pixels,
            width,
            height,
            pitch,
            primary: false,
        }),
        _ => Err(0x8007_000e), // E_OUTOFMEMORY: never alias an off-screen buffer.
    }
}

fn ddraw_create_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    // Mobile DDSURFACEDESC has lXPitch before dwBackBufferCount.
    if desc != 0
        && ctx.cpu.read_u32_le(desc)? == DDSURFACEDESC_SIZE
        && ctx.cpu.read_u32_le(desc + 4)? & (1 | DDSD_BACKBUFFERCOUNT) == (1 | DDSD_BACKBUFFERCOUNT)
        && ctx.cpu.read_u32_le(desc + 100)? & CE_PRIMARY_FLIP == CE_PRIMARY_FLIP
    {
        let count = ctx.cpu.read_u32_le(desc + 24)?;
        return create_flip_chain(ctx, out, count, &SURFACE_METHODS);
    }
    let record = match surface_from_desc(ctx, desc) {
        Ok(record) => record,
        Err(error) => {
            if out != 0 {
                ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            }
            return Ok(DispatchOutcome::ReturnedR0(error));
        }
    };
    let outcome = create_surface_described(ctx, out, record)?;
    // A game that asked for a specific off-screen size expects the
    // descriptor it passed in to come back filled with the pitch and the
    // surface pointer it will draw through.
    if desc != 0 {
        let size = ctx.cpu.read_u32_le(desc).unwrap_or(0);
        if matches!(size, DDSURFACEDESC_SIZE | 124) {
            write_record_desc(ctx, desc, record)?;
        }
    }
    Ok(outcome)
}

fn ddraw4_create_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    if desc != 0
        && ctx.cpu.read_u32_le(desc).ok() == Some(124)
        && ctx.cpu.read_u32_le(desc + 4)? & (1 | DDSD_BACKBUFFERCOUNT) == (1 | DDSD_BACKBUFFERCOUNT)
        && ctx.cpu.read_u32_le(desc + 104)? & PRIMARY_FLIP_CAPS == PRIMARY_FLIP_CAPS
    {
        let count = ctx.cpu.read_u32_le(desc + 20)?;
        return create_flip_chain(ctx, out, count, &SURFACE5_METHODS);
    }
    ensure_framebuffer(ctx)?;
    let record = match surface_from_desc(ctx, desc) {
        Ok(record) => record,
        Err(error) => {
            if out != 0 {
                ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            }
            return Ok(DispatchOutcome::ReturnedR0(error));
        }
    };
    let object = alloc_object_with(
        ctx,
        &SURFACE4_METHODS,
        FAKE_SURFACE,
        &record.private_words(),
    )?;
    if out != 0 {
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    if object == 0 && !record.primary {
        ctx.kernel.heap.free(record.pixels);
    }
    Ok(DispatchOutcome::ReturnedR0(if object == 0 {
        0x8007_000e
    } else {
        0
    }))
}

fn alloc_flip_surface(
    ctx: &mut CallCtx<'_>,
    record: SurfaceRecord,
    backbuffer: u32,
    methods: &[&str],
) -> Result<u32, KernelError> {
    let mut private = [0; 8];
    private[..6].copy_from_slice(&record.private_words());
    private[0] = FLIP_SURFACE_MAGIC;
    private[6] = 1;
    private[7] = backbuffer;
    alloc_object_with(ctx, methods, FAKE_SURFACE, &private)
}

fn alloc_flip_member(
    ctx: &mut CallCtx<'_>,
    panel: SurfaceRecord,
    pitch: u32,
    primary: bool,
    backbuffer: u32,
    methods: &[&str],
) -> Result<u32, KernelError> {
    let owned = !primary || pitch != panel.pitch;
    let mut record = SurfaceRecord {
        primary,
        pitch,
        ..panel
    };
    if owned {
        let Some(pixels) = pitch
            .checked_mul(panel.height)
            .and_then(|bytes| ctx.kernel.heap.alloc(bytes))
        else {
            return Ok(0);
        };
        record.pixels = pixels;
    }
    let object = (|| {
        if primary && owned {
            let area = (0, 0, panel.width, panel.height);
            copy_rect(ctx, panel, area, record, area)?;
        }
        alloc_flip_surface(ctx, record, backbuffer, methods)
    })();
    if owned && !matches!(object, Ok(pointer) if pointer != 0) {
        ctx.kernel.heap.free(record.pixels);
    }
    object
}

fn create_flip_chain(
    ctx: &mut CallCtx<'_>,
    out: u32,
    count: u32,
    methods: &[&str],
) -> Result<DispatchOutcome, KernelError> {
    if out == 0 || ctx.cpu.check_guest_access(out, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if count != 1 {
        return Ok(DispatchOutcome::ReturnedR0(if count == 0 {
            DDERR_INVALIDPARAMS
        } else {
            0x8000_4001 // E_NOTIMPL: only a single back buffer is supported.
        }));
    }
    ensure_framebuffer(ctx)?;
    let panel = panel_record(ctx);
    // The native Gizmondo flip surfaces have one extra RGB565 word per row.
    // The visible display still has 320 columns and its own packed storage.
    let pitch = if (panel.width, panel.height) == (320, 240) && ctx.kernel.is_gizmondo() {
        panel.pitch + 2
    } else {
        panel.pitch
    };
    let back = alloc_flip_member(ctx, panel, pitch, false, 0, methods)?;
    if back == 0 {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_OUTOFMEMORY));
    }
    let front = match alloc_flip_member(ctx, panel, pitch, true, back, methods) {
        Ok(front) if front != 0 => front,
        other => {
            release_flip_surface(ctx, back)?;
            return other.map(|_| DispatchOutcome::ReturnedR0(DDERR_OUTOFMEMORY));
        }
    };
    if let Err(error) = ctx.cpu.write_mem(out, &front.to_le_bytes()) {
        release_flip_surface(ctx, front)?;
        return Err(error.into());
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Slot 8 is `FlipToGDISurface`, which takes no arguments at all.
///
/// A cabinet built against a vtable we have not seen still occasionally
/// aims its `CreateSurface` here; a descriptor-shaped `r1` and an
/// out-pointer in `r2` are not something the real method is ever called
/// with, so treating that shape as a surface creation costs nothing and
/// keeps those titles booting.
fn ddraw_flip_to_gdi_or_create_surface(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    let size = ctx.cpu.read_u32_le(desc).unwrap_or(0);
    let looks_like_surface_desc = desc != 0
        && out != 0
        && (matches!(size, 0x6c | 0x7c)
            || ((0x5fff_0000..0x6000_0000).contains(&desc)
                && (0x5fff_0000..0x6000_0000).contains(&out)));
    if looks_like_surface_desc {
        log::debug!("DirectDraw slot 8 used as CreateSurface(desc=0x{desc:08x}, out=0x{out:08x})");
        return create_surface_at(ctx, out);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn clipper_qi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if out != 0 {
        let object = ctx.arg_u32(0)?;
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

const CLIP_TAG: u32 = u32::from_le_bytes(*b"CLP1");
const PAL_TAG: u32 = u32::from_le_bytes(*b"PAL1");
fn unsupported_ddraw(_: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0x8000_4001))
}
fn return_word(ctx: &mut CallCtx<'_>, value: u32) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4003));
    }
    ctx.cpu.write_mem(out, &value.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(0))
}
// Objects created by earlier snapshots have only a vtable pointer.
fn private_object(ctx: &mut CallCtx<'_>, tag: u32) -> Result<Option<u32>, KernelError> {
    let p = ctx.arg_u32(0)?;
    if ctx.kernel.heap.msize(p).unwrap_or(0) < 12 || ctx.cpu.read_u32_le(p + 4)? != tag {
        return Ok(None);
    }
    Ok(Some(p))
}
fn clipper_get_hwnd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(p) = private_object(ctx, CLIP_TAG)? else {
        return unsupported_ddraw(ctx);
    };
    let hwnd = ctx.cpu.read_u32_le(p + 8)?;
    return_word(ctx, hwnd)
}
fn clipper_set_hwnd(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(p) = private_object(ctx, CLIP_TAG)? else {
        return unsupported_ddraw(ctx);
    };
    if ctx.arg_u32(1)? != 0 {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let hwnd = ctx.arg_u32(2)?;
    ctx.cpu.write_mem(p + 8, &hwnd.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn palette_qi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if out != 0 {
        let object = ctx.arg_u32(0)?;
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn palette_shape(flags: u32) -> Option<(u32, u32)> {
    let entries = match flags & 0x305 {
        0x100 => 2,
        0x200 => 4,
        1 => 16,
        4 => 256,
        _ => return None,
    };
    Some((entries, if flags & 2 != 0 { 1 } else { 4 }))
}
fn palette_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(p) = private_object(ctx, PAL_TAG)? else {
        return unsupported_ddraw(ctx);
    };
    let flags = ctx.cpu.read_u32_le(p + 8)?;
    return_word(ctx, flags)
}
fn palette_entries(ctx: &mut CallCtx<'_>, set: bool) -> Result<DispatchOutcome, KernelError> {
    let Some(p) = private_object(ctx, PAL_TAG)? else {
        return unsupported_ddraw(ctx);
    };
    let Some((capacity, stride)) = palette_shape(ctx.cpu.read_u32_le(p + 8)?) else {
        return unsupported_ddraw(ctx);
    };
    let start = ctx.arg_u32(2)?;
    let count = ctx.arg_u32(3)?;
    let buffer = ctx.arg_u32(4)?;
    if ctx.arg_u32(1)? != 0
        || start >= capacity
        || count == 0
        || count > capacity - start
        || ctx.kernel.heap.msize(p).unwrap_or(0) < 12 + capacity * stride
    {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let n = count * stride;
    if !crate::guest_memory::access(ctx, buffer, n, if set { Prot::READ } else { Prot::WRITE })? {
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4003));
    }
    let entries = p + 12 + start * stride;
    let (src, dst) = if set {
        (buffer, entries)
    } else {
        (entries, buffer)
    };
    let bytes = ctx.cpu.read_mem(src, n)?;
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Keep the same deadline when the scheduler re-enters this thunk.
pub(crate) fn wait_display(
    ctx: &mut CallCtx<'_>,
    blank: Option<bool>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    wait_display_with(
        ctx,
        blank,
        pocket_kernel::framebuffer::DirectDrawTiming::present_deadline,
    )
}

pub(crate) fn wait_display_with(
    ctx: &mut CallCtx<'_>,
    blank: Option<bool>,
    present: impl FnOnce(
        &pocket_kernel::framebuffer::DirectDrawTiming,
        std::time::Instant,
    ) -> std::time::Instant,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let thread = ctx.kernel.current_thread;
    let outcome = wait_once(ctx, |clock, now| {
        match blank {
            Some(end) => clock.blank_deadline(now, end),
            None => {
                if clock.recent_blank.get(&thread).is_some_and(|last| {
                    now.saturating_duration_since(*last)
                        < pocket_kernel::framebuffer::DirectDrawTiming::PERIOD
                }) {
                    // A vblank wait pays for normal LCD synchronization, but
                    // cannot bypass a lower user-selected frame ceiling.
                    clock.frame_limit_deadline(now)
                } else {
                    present(clock, now)
                }
            }
        }
    })?;
    if outcome.is_none() && blank.is_none() {
        ctx.kernel
            .framebuffer
            .directdraw
            .recent_blank
            .remove(&thread);
    }
    Ok(outcome)
}

/// Run the submission once. Cooperative retries only wait for its original deadline.
pub(crate) fn wait_once(
    ctx: &mut CallCtx<'_>,
    begin: impl FnOnce(
        &pocket_kernel::framebuffer::DirectDrawTiming,
        std::time::Instant,
    ) -> std::time::Instant,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?,
    );
    let now = std::time::Instant::now();
    let clock = &mut ctx.kernel.framebuffer.directdraw;
    let deadline = if let Some(deadline) = clock.pending.get(&key) {
        *deadline
    } else {
        let deadline = begin(clock, now);
        clock.pending.insert(key, deadline);
        deadline
    };
    if let Some(outcome) = crate::coredll::wait_display_until(ctx, deadline)? {
        return Ok(Some(outcome));
    }
    ctx.kernel.framebuffer.directdraw.pending.remove(&key);
    Ok(None)
}

fn ddraw_wait_for_vertical_blank(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    if flags != 1 && flags != 4 {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    if let Some(outcome) = wait_display(ctx, Some(flags == 4))? {
        return Ok(outcome);
    }
    ctx.kernel
        .framebuffer
        .directdraw
        .recent_blank
        .insert(ctx.kernel.current_thread, std::time::Instant::now());
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_get_vertical_blank_status(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if out != 0 {
        let blank = u32::from(
            ctx.kernel
                .framebuffer
                .directdraw
                .in_blank(std::time::Instant::now()),
        );
        ctx.cpu.write_mem(out, &blank.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_get_scan_line(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    let clock = &ctx.kernel.framebuffer.directdraw;
    let phase = clock.epoch.elapsed().as_nanos()
        % pocket_kernel::framebuffer::DirectDrawTiming::PERIOD.as_nanos();
    let line = (phase * u128::from(ctx.kernel.framebuffer.height)
        / pocket_kernel::framebuffer::DirectDrawTiming::PERIOD.as_nanos()) as u32;
    if out != 0 {
        ctx.cpu.write_mem(out, &line.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_enum_surfaces(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_enum_display_modes(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_get_display_mode(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(1)?;
    if desc != 0 && !(0x5000_0000..0x5f00_0000).contains(&desc) {
        write_surface_desc(ctx, desc, SYNTHETIC_FRAMEBUFFER_BASE)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ddraw_get_gdi_surface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    create_surface_at(ctx, out)
}

fn ddraw_get_surface_from_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    create_surface_at(ctx, out)
}

/// `GetAvailableVidMem(LPDDSCAPS, LPDWORD total, LPDWORD free)`.
///
/// Zero free bytes is a real answer on a real device, and a game that
/// believes it reports out of memory instead of allocating a surface, so
/// report the panel's own size as available.
fn ddraw_get_available_vid_mem(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let total = ctx.arg_u32(2)?;
    let free = ctx.arg_u32(3)?;
    let window = ctx.arg_u32(1)?;
    // Slot 20 in the retained IDirectDraw header is SetCooperativeLevel.
    // Its HWND and flags are not output pointers for GetAvailableVidMem.
    // DDSCL_NORMAL also permits a null HWND. In this two-argument call
    // the fourth register is unrelated to the method, not a free-byte output.
    const DDSCL_NORMAL: u32 = 0x8;
    let legacy_args = (window == 0 && total == DDSCL_NORMAL)
        || (total != 0 && total & !0x1ff == 0 && ctx.kernel.window_procs.contains_key(&window));
    if legacy_args {
        // Only slot 20 of the compact CE table is ambiguous. A real DD4
        // memory query uses slot 23, even if a bad pointer looks like flags.
        let object = ctx.arg_u32(0)?;
        let slot = dynamic_address(ctx, "ddraw_get_available_vid_mem");
        if slot != 0 && crate::guest_memory::access(ctx, object, 4, Prot::READ)? {
            let table = ctx.cpu.read_u32_le(object)?;
            if let Some(addr) = table.checked_add(20 * 4) {
                if table != 0
                    && crate::guest_memory::access(ctx, addr, 4, Prot::READ)?
                    && ctx.cpu.read_u32_le(addr)? == slot
                {
                    return ddraw_set_cooperative_level(ctx);
                }
            }
        }
        return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
    }
    // Probe both outputs before publishing either value.
    for out in [total, free] {
        if out != 0 && !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
            return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
        }
    }
    let bytes = ctx.kernel.framebuffer.byte_size().saturating_mul(4);
    if total != 0 {
        ctx.cpu.write_mem(total, &bytes.to_le_bytes())?;
    }
    if free != 0 {
        ctx.cpu.write_mem(free, &bytes.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// The compact CE DDCAPS has independent surface, blit and overlay masks.
fn ddraw_get_caps(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const CE_CAPS_SIZE: u32 = 112;
    let object = ctx.arg_u32(0)?;
    let driver = ctx.arg_u32(1)?;
    let emulation = ctx.arg_u32(2)?;
    let video_memory = ctx.kernel.framebuffer.byte_size().saturating_mul(4);
    for out in [driver, emulation] {
        // Some CE clients pass zeroed output structures. Never assume a
        // smaller explicit size can accommodate a complete DDCAPS.
        if out == 0 {
            continue;
        }
        let declared = ctx.cpu.read_u32_le(out).ok();
        if declared != Some(CE_CAPS_SIZE)
            && !(declared == Some(0) && has_method(ctx, object, 9, "ddraw_get_caps"))
        {
            continue;
        }
        if ctx
            .cpu
            .check_guest_access(out, CE_CAPS_SIZE, Prot::WRITE)
            .is_err()
        {
            return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
        }
        let mut caps = [0u32; (CE_CAPS_SIZE / 4) as usize];
        caps[0] = CE_CAPS_SIZE;
        caps[1] = video_memory;
        caps[2] = video_memory;
        // BACKBUFFER | FLIP | OVERLAY | PRIMARYSURFACE | SYSTEMMEMORY | VIDEOMEMORY
        caps[4] = 0x01d6;
        caps[7] = 3; // DDBLTCAPS_READSYSMEM | DDBLTCAPS_WRITESYSMEM
        caps[18] = 0x8000_0001; // DDOVERLAYCAPS_OVERLAYSUPPORT | DDOVERLAYCAPS_FLIP
        caps[19] = 1;
        caps[20] = u32::from(ctx.kernel.framebuffer.directdraw.overlay.is_some());
        ctx.cpu
            .write_mem(out, &caps.map(u32::to_le_bytes).concat())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_update_overlay(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_kernel::framebuffer::DirectDrawOverlay;
    const HIDE: u32 = 0x20;
    const SHOW: u32 = 0x400;
    const WAITS: u32 = 0xc000;
    let object = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(4)?;
    let clock = &mut ctx.kernel.framebuffer.directdraw;
    if flags & HIDE != 0 {
        if clock
            .overlay
            .is_some_and(|overlay| overlay.surface == object)
        {
            clock.overlay = None;
            publish_framebuffer(ctx)?;
        }
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if flags & !(SHOW | WAITS) != 0 {
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4001)); // E_NOTIMPL
    }
    let source_rect = ctx.arg_u32(1)?;
    let dest_object = ctx.arg_u32(2)?;
    let dest_rect = ctx.arg_u32(3)?;
    let Some(source) = surface_record(ctx, object).filter(|surface| !surface.primary) else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    let Some(dest) = surface_record(ctx, dest_object).filter(|surface| surface.primary) else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    if ctx
        .kernel
        .framebuffer
        .directdraw
        .overlay
        .is_some_and(|overlay| overlay.surface != object)
    {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_000e));
    }
    let source = read_blt_rect(ctx, source_rect, source);
    let destination = read_blt_rect(ctx, dest_rect, dest);
    ctx.kernel.framebuffer.directdraw.overlay = Some(DirectDrawOverlay {
        surface: object,
        source,
        destination,
    });
    publish_framebuffer(ctx)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_get_overlay_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let Some(overlay) = ctx
        .kernel
        .framebuffer
        .directdraw
        .overlay
        .filter(|overlay| overlay.surface == object)
    else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    for (arg, value) in [(1, overlay.destination.0), (2, overlay.destination.1)] {
        let out = ctx.arg_u32(arg)?;
        ctx.cpu.write_mem(out, &(value as i32).to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_set_overlay_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let x = i64::from(ctx.arg_u32(1)? as i32);
    let y = i64::from(ctx.arg_u32(2)? as i32);
    let Some(overlay) = ctx
        .kernel
        .framebuffer
        .directdraw
        .overlay
        .as_mut()
        .filter(|overlay| overlay.surface == object)
    else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    let (left, top, right, bottom) = overlay.destination;
    overlay.destination = (x, y, x + right - left, y + bottom - top);
    publish_framebuffer(ctx)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_add_ref(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if !flip_surface(ctx, object) {
        return add_ref(ctx);
    }
    Ok(DispatchOutcome::ReturnedR0(retain_flip_surface(
        ctx, object,
    )?))
}

fn retain_flip_surface(ctx: &mut CallCtx<'_>, object: u32) -> Result<u32, KernelError> {
    let count = ctx
        .cpu
        .read_u32_le(object + SURFACE_REFCOUNT)?
        .saturating_add(1);
    ctx.cpu
        .write_mem(object + SURFACE_REFCOUNT, &count.to_le_bytes())?;
    Ok(count)
}

fn release_flip_surface(ctx: &mut CallCtx<'_>, object: u32) -> Result<u32, KernelError> {
    let count = ctx
        .cpu
        .read_u32_le(object + SURFACE_REFCOUNT)?
        .saturating_sub(1);
    if count != 0 {
        ctx.cpu
            .write_mem(object + SURFACE_REFCOUNT, &count.to_le_bytes())?;
        return Ok(count);
    }
    close_surface_dc(ctx, object)?;
    let table = ctx.cpu.read_u32_le(object)?;
    if let Some(record) = surface_record(ctx, object) {
        if record.primary {
            forget_primary_lock(ctx, record.pixels);
            if let Some(back) = flip_backbuffer(ctx, object) {
                release_flip_surface(ctx, back)?;
            }
        }
        if record.pixels != SYNTHETIC_FRAMEBUFFER_BASE {
            ctx.kernel.heap.free(record.pixels);
        }
    }
    ctx.cpu.write_mem(object + 4, &0u32.to_le_bytes())?;
    ctx.kernel.heap.free(table);
    ctx.kernel.heap.free(object);
    Ok(0)
}

/// A chain owns one attachment. Both CANCEL and CONTINUE therefore end
/// enumeration after the first callback. The caller owns its returned reference.
fn surface_enum_attached(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};

    // The callback can release either surface. Resume without touching them.
    if Frame::pending(ctx, WINCE)? {
        let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
        return Frame::enter(ctx, WINCE, owner)?.finish(ctx, 0);
    }
    let object = ctx.arg_u32(0)?;
    let user = ctx.arg_u32(1)?;
    let callback = ctx.arg_u32(2)?;
    if callback == 0 {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
    }
    let Some(back) = flip_backbuffer(ctx, object) else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let Some(record) = surface_record(ctx, back) else {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_NOTFOUND));
    };
    let compact = has_method(ctx, object, 5, "surface_enum_attached");
    let size = if compact { DDSURFACEDESC_SIZE } else { 124 };
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let Some(desc) = ctx.kernel.heap.alloc(size) else {
        return frame.finish(ctx, DDERR_OUTOFMEMORY);
    };
    if let Err(error) = frame.own(ctx, desc) {
        ctx.kernel.heap.free(desc);
        frame.finish(ctx, 0)?;
        return Err(error);
    }
    let setup = (|| {
        write_flip_desc(ctx, desc, record, compact)?;
        retain_flip_surface(ctx, back)
    })();
    if let Err(error) = setup {
        frame.finish(ctx, 0)?;
        return Err(error);
    }
    match frame.call(ctx, 1, callback, [back, desc, user, 0]) {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            release_flip_surface(ctx, back)?;
            frame.finish(ctx, 0)?;
            Err(error)
        }
    }
}

fn surface_get_attached(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let caps = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    if caps == 0 || out == 0 || ctx.cpu.check_guest_access(out, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
    }
    let requested = match ctx.cpu.read_u32_le(caps) {
        Ok(caps) => caps,
        Err(_) => return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS)),
    };
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    let Some(back) = flip_backbuffer(ctx, object).filter(|_| {
        requested & DDSCAPS_BACKBUFFER != 0
            && requested & !(DDSCAPS_BACKBUFFER | DDSCAPS_COMPLEX | DDSCAPS_FLIP) == 0
    }) else {
        return Ok(DispatchOutcome::ReturnedR0(DDERR_NOTFOUND));
    };
    ctx.cpu.write_mem(out, &back.to_le_bytes())?;
    retain_flip_surface(ctx, back)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_release(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if flip_surface(ctx, object) {
        if ctx
            .kernel
            .framebuffer
            .directdraw
            .overlay
            .is_some_and(|overlay| overlay.surface == object)
            && ctx.cpu.read_u32_le(object + SURFACE_REFCOUNT)? == 1
        {
            ctx.kernel.framebuffer.directdraw.overlay = None;
            publish_framebuffer(ctx)?;
        }
        return Ok(DispatchOutcome::ReturnedR0(release_flip_surface(
            ctx, object,
        )?));
    }
    close_surface_dc(ctx, object)?;
    if ctx
        .kernel
        .framebuffer
        .directdraw
        .overlay
        .is_some_and(|overlay| overlay.surface == object)
    {
        ctx.kernel.framebuffer.directdraw.overlay = None;
        publish_framebuffer(ctx)?;
    }
    release(ctx)
}

fn ddraw_ok(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_ok(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn add_ref(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn release(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_qi(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if out != 0 {
        let this = ctx.arg_u32(0)?;
        let iid = requested_iid(ctx)?;
        if flip_surface(ctx, this) {
            const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
            if !matches!(iid, IID_SURFACE_CE | IID_SURFACE4 | IID_IUNKNOWN) {
                ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
                return Ok(DispatchOutcome::ReturnedR0(E_NOINTERFACE));
            }
            ctx.cpu.write_mem(out, &this.to_le_bytes())?;
            retain_flip_surface(ctx, this)?;
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let table = if iid == IID_SURFACE_CE {
            let retained = ctx
                .cpu
                .read_u32_le(this)
                .ok()
                .and_then(|table| ctx.cpu.read_u32_le(table + 25 * 4).ok())
                .is_some_and(|address| {
                    address != 0 && address == dynamic_address(ctx, "surface_lock")
                });
            Some(if retained {
                SURFACE_COMPAT_METHODS.as_slice()
            } else {
                SURFACE_METHODS.as_slice()
            })
        } else if iid == IID_SURFACE4 {
            Some(SURFACE4_METHODS.as_slice())
        } else {
            None
        };
        let object = if let (Some(table), Some(record)) = (table, surface_record(ctx, this)) {
            // Interface views share pixel storage and geometry, not a fresh
            // framebuffer. SkyStriker switches Surface4 to the CE interface.
            alloc_object_with(ctx, table, FAKE_SURFACE, &record.private_words())?
        } else {
            this
        };
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
        if object == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0x8000_000e));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_status(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `DDPIXELFORMAT` for the emulated RGB565 panel, as CE lays it out: an
/// eight-DWORD structure with the alpha mask last.
fn pixel_format_bytes() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0..4].copy_from_slice(&32u32.to_le_bytes()); // dwSize
    bytes[4..8].copy_from_slice(&0x40u32.to_le_bytes()); // dwFlags = DDPF_RGB
    bytes[12..16].copy_from_slice(&16u32.to_le_bytes()); // dwRGBBitCount
    bytes[16..20].copy_from_slice(&0xf800u32.to_le_bytes()); // dwRBitMask
    bytes[20..24].copy_from_slice(&0x07e0u32.to_le_bytes()); // dwGBitMask
    bytes[24..28].copy_from_slice(&0x001fu32.to_le_bytes()); // dwBBitMask
    bytes
}

/// `DDSURFACEDESC` for the emulated panel, in the Windows CE layout.
///
/// CE's struct is 108 bytes and carries an `lXPitch` (bytes to the next
/// pixel to the right) that the desktop struct does not have, which moves
/// `lpSurface` to offset 32 and the pixel format to offset 68. Writing
/// the desktop offsets here put the surface pointer four bytes past where
/// the guest reads it, and the pixel format four bytes past that: Tower
/// Bloxx locked the primary surface, read a NULL `lpSurface` and drew
/// nothing for the whole run.
fn surface_desc_bytes(width: u32, height: u32, pitch: u32, surface: u32) -> [u8; 108] {
    let mut bytes = [0u8; 108];
    let flags = 0x0000_0001 // DDSD_CAPS
        | 0x0000_0002 // DDSD_HEIGHT
        | 0x0000_0004 // DDSD_WIDTH
        | 0x0000_0008 // DDSD_PITCH
        | 0x0000_0010 // DDSD_XPITCH
        | 0x0000_0800 // DDSD_LPSURFACE
        | 0x0000_1000 // DDSD_PIXELFORMAT
        | 0x0008_0000u32; // DDSD_SURFACESIZE
    bytes[0..4].copy_from_slice(&DDSURFACEDESC_SIZE.to_le_bytes());
    bytes[4..8].copy_from_slice(&flags.to_le_bytes());
    bytes[8..12].copy_from_slice(&height.to_le_bytes());
    bytes[12..16].copy_from_slice(&width.to_le_bytes());
    bytes[16..20].copy_from_slice(&pitch.to_le_bytes()); // lPitch
    bytes[20..24].copy_from_slice(&2u32.to_le_bytes()); // lXPitch
    bytes[32..36].copy_from_slice(&surface.to_le_bytes()); // lpSurface
    bytes[68..100].copy_from_slice(&pixel_format_bytes()); // ddpfPixelFormat
    bytes[100..104].copy_from_slice(&0x40u32.to_le_bytes()); // DDSCAPS_PRIMARYSURFACE
    bytes[104..108].copy_from_slice(&(pitch.saturating_mul(height)).to_le_bytes());
    bytes
}

/// The retained DirectDraw4 ABI uses DDSURFACEDESC2 (124 bytes).
/// Its pointer/pixel format/caps offsets differ from the 108-byte CE struct.
fn surface_desc2_bytes(
    width: u32,
    height: u32,
    pitch: u32,
    surface: u32,
    primary: bool,
) -> [u8; 124] {
    let mut bytes = [0u8; 124];
    let flags = 0x1u32 | 0x2 | 0x4 | 0x8 | 0x800 | 0x1000;
    for (offset, value) in [
        (0, 124u32),
        (4, flags),
        (8, height),
        (12, width),
        (16, pitch),
        (36, surface),
        (104, if primary { 0x200 } else { 0x40 }),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[72..104].copy_from_slice(&pixel_format_bytes());
    bytes
}

fn write_surface_desc(ctx: &mut CallCtx<'_>, desc: u32, surface: u32) -> Result<(), KernelError> {
    let record = panel_record(ctx);
    write_record_desc(
        ctx,
        desc,
        SurfaceRecord {
            pixels: surface,
            ..record
        },
    )
}

/// Lock, GetSurfaceDesc and enumeration must agree on the attachment role.
fn write_flip_desc(
    ctx: &mut CallCtx<'_>,
    desc: u32,
    record: SurfaceRecord,
    compact: bool,
) -> Result<(), KernelError> {
    let SurfaceRecord {
        width,
        height,
        pitch,
        pixels,
        primary,
    } = record;
    if compact {
        let mut bytes = surface_desc_bytes(width, height, pitch, pixels);
        let caps = if primary {
            CE_PRIMARY_FLIP
        } else {
            CE_BACKBUFFER | CE_FLIP
        };
        bytes[100..104].copy_from_slice(&caps.to_le_bytes());
        ctx.cpu.write_mem(desc, &bytes)?;
    } else {
        let mut bytes = surface_desc2_bytes(width, height, pitch, pixels, primary);
        let caps = if primary {
            PRIMARY_FLIP_CAPS
        } else {
            DDSCAPS_BACKBUFFER | DDSCAPS_FLIP
        };
        bytes[104..108].copy_from_slice(&caps.to_le_bytes());
        ctx.cpu.write_mem(desc, &bytes)?;
    }
    Ok(())
}

fn write_record_desc(
    ctx: &mut CallCtx<'_>,
    desc: u32,
    record: SurfaceRecord,
) -> Result<(), KernelError> {
    if desc == 0 {
        return Ok(());
    }
    let size = ctx.cpu.read_u32_le(desc)?;
    if size == 124 {
        let bytes = surface_desc2_bytes(
            record.width,
            record.height,
            record.pitch,
            record.pixels,
            record.primary,
        );
        ctx.cpu.write_mem(desc, &bytes)?;
    } else {
        let bytes = surface_desc_bytes(record.width, record.height, record.pitch, record.pixels);
        ctx.cpu.write_mem(desc, &bytes)?;
    }
    Ok(())
}

/// `GetColorKey(DWORD dwFlags, LPDDCOLORKEY lpDDColorKey)` — the key is
/// the *second* argument, so it lands in `r2`.
fn surface_get_color_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let color_key = ctx.arg_u32(2)?;
    if color_key != 0 {
        ctx.cpu.write_mem(color_key, &[0; 8])?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_get_pixel_format(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if out != 0 {
        let bytes = pixel_format_bytes();
        ctx.cpu.write_mem(out, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_desc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(1)?;
    let record = this_surface(ctx)?.unwrap_or_else(|| panel_record(ctx));
    if desc != 0 {
        let object = ctx.arg_u32(0)?;
        if flip_surface(ctx, object) {
            let compact = has_method(ctx, object, 5, "surface_enum_attached");
            write_flip_desc(ctx, desc, record, compact)?;
        } else {
            write_record_desc(ctx, desc, record)?;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_get_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    if out == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let Some(surface) = surface_record(ctx, object) else {
        ctx.cpu
            .write_mem(out, &pocket_kernel::gdi::GDI_SCREEN_DC.to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx
        .kernel
        .framebuffer
        .directdraw
        .surface_dcs
        .contains_key(&object)
    {
        return Ok(DispatchOutcome::ReturnedR0(0x8876_026c)); // DDERR_DCALREADYCREATED
    }
    ctx.cpu
        .check_guest_access(out, 4, pocket_cpu::Prot::WRITE)?;
    let bitmap = ctx
        .kernel
        .gdi
        .register_dib(pocket_kernel::gdi::Bitmap::new_dib(
            surface.width,
            surface.height,
            16,
            surface.pixels,
            surface.pitch,
            false,
            Vec::new(),
            false,
        ));
    let dc = ctx.kernel.gdi.create_memory_dc();
    ctx.kernel.gdi.select_into(dc, bitmap);
    crate::coredll::sync_dib_from_guest(ctx, dc)?;
    ctx.cpu.write_mem(out, &dc.to_le_bytes())?;
    ctx.kernel
        .framebuffer
        .directdraw
        .surface_dcs
        .insert(object, (dc, bitmap));
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn close_surface_dc(ctx: &mut CallCtx<'_>, object: u32) -> Result<(), KernelError> {
    if let Some((dc, bitmap)) = ctx
        .kernel
        .framebuffer
        .directdraw
        .surface_dcs
        .get(&object)
        .copied()
    {
        crate::coredll::sync_bitmap_to_guest(ctx, bitmap)?;
        ctx.kernel
            .framebuffer
            .directdraw
            .surface_dcs
            .remove(&object);
        ctx.kernel.gdi.delete(dc);
        ctx.kernel.gdi.delete(bitmap);
        if let Some(record) = surface_record(ctx, object) {
            if record.primary
                || ctx
                    .kernel
                    .framebuffer
                    .directdraw
                    .overlay
                    .is_some_and(|overlay| overlay.surface == object)
            {
                publish_surface(ctx, record)?;
            }
        }
    }
    Ok(())
}

fn surface_release_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let dc = ctx.arg_u32(1)?;
    if let Some(&(expected, _)) = ctx.kernel.framebuffer.directdraw.surface_dcs.get(&object) {
        if dc != expected {
            return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
        }
        close_surface_dc(ctx, object)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_get_dd_interface(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if out != 0 {
        ctx.cpu.write_mem(out, &0xDEAD_DD01u32.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ensure_framebuffer(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    if !ctx.kernel.fb_mapped {
        let size = pocket_cpu::round_up_to_page(ctx.kernel.framebuffer.byte_size());
        ctx.cpu
            .map_region(SYNTHETIC_FRAMEBUFFER_BASE, size, Prot::READ | Prot::WRITE)?;
        ctx.cpu.write_mem(
            SYNTHETIC_FRAMEBUFFER_BASE,
            &ctx.kernel
                .framebuffer
                .cpu()
                .map_err(KernelError::Dispatch)?
                .pixels,
        )?;
        ctx.kernel.fb_mapped = true;
    }
    Ok(())
}

fn surface_is_lost(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_lock(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ensure_framebuffer(ctx)?;
    let object = ctx.arg_u32(0)?;
    let mut retained = false;
    // A compact slot-19 Lock resolves the ambiguous view in the other
    // direction. Later SetPalette calls must not reclassify it from stale args.
    if let Ok(table) = ctx.cpu.read_u32_le(object) {
        let ambiguous = dynamic_address(ctx, "surface_ce_palette_or_legacy_lock");
        if ambiguous != 0 && ctx.cpu.read_u32_le(table + 25 * 4).ok() == Some(ambiguous) {
            write_vtable(ctx, table, &SURFACE_METHODS)?;
        }
        let lock = dynamic_address(ctx, "surface_lock");
        retained = lock != 0 && ctx.cpu.read_u32_le(table + 25 * 4).ok() == Some(lock);
    }
    let desc = ctx.arg_u32(2)?;
    let record = this_surface(ctx)?.unwrap_or_else(|| panel_record(ctx));
    if desc != 0 {
        if flip_surface(ctx, object) {
            write_flip_desc(ctx, desc, record, !retained)?;
        } else if retained {
            // The retained interface returns DDSURFACEDESC2. Some DXPAK
            // callers pass an uninitialized output structure; its contents
            // must not select the compact header's different field offsets.
            let bytes = surface_desc2_bytes(
                record.width,
                record.height,
                record.pitch,
                record.pixels,
                record.primary,
            );
            ctx.cpu.write_mem(desc, &bytes)?;
        } else {
            write_record_desc(ctx, desc, record)?;
        }
    }
    if record.primary {
        let full_writer = ctx.arg_u32(1)? == 0 && ctx.arg_u32(3)? & 0x10 == 0;
        if record.pixels == SYNTHETIC_FRAMEBUFFER_BASE {
            let clock = &mut ctx.kernel.framebuffer.directdraw;
            clock.main_panel_lock = full_writer && ctx.kernel.current_thread == 0;
            clock.panel_boundary_seen = false;
        }
        ctx.kernel
            .framebuffer
            .directdraw
            .primary_locks
            .insert(record.pixels);
        // Full-frame writers use Unlock as their presentation boundary.
        // Readback and partial locks must not throttle every read or sprite.
        if full_writer {
            ctx.kernel
                .framebuffer
                .directdraw
                .paced_primary_locks
                .insert(record.pixels);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_ce_palette_or_legacy_lock(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let desc = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    let object = ctx.arg_u32(0)?;
    // SetPalette has no descriptor argument. A writable DDSURFACEDESC2
    // and supported lock flags identify the older header's slot 25.
    let initialized = ctx.cpu.read_u32_le(desc).ok() == Some(124);
    let write_only_output =
        !initialized && ctx.arg_u32(1)? == 0 && flags & 0x20 != 0 && ctx.arg_u32(4)? == 0;
    if flags & !0x1fff == 0
        && (initialized || write_only_output)
        && ctx.cpu.check_guest_access(desc, 124, Prot::WRITE).is_ok()
        && surface_record(ctx, object).is_some()
    {
        let table = ctx.cpu.read_u32_le(object)?;
        write_vtable(ctx, table, &SURFACE5_METHODS)?;
        return surface_lock(ctx);
    }
    surface_ok(ctx)
}

/// Read the guest's writes back out of the mapping and publish them.
///
/// This is one of the two presentation points for a DirectDraw title, so
/// it is also where `frame_counter` moves — and only when the pixels
/// actually changed, per invariant 10.
fn publish_framebuffer(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    ensure_framebuffer(ctx)?;
    let mut pixels = vec![0u8; ctx.kernel.framebuffer.byte_size() as usize];
    ctx.cpu
        .read_mem_into(SYNTHETIC_FRAMEBUFFER_BASE, &mut pixels)?;
    if let Some(overlay) = ctx.kernel.framebuffer.directdraw.overlay {
        if let Some(surface) = surface_record(ctx, overlay.surface) {
            stretch_rect_into(
                ctx,
                surface,
                overlay.source,
                panel_record(ctx),
                overlay.destination,
                Some(&mut pixels),
            )?;
        }
    }
    if pixels
        != ctx
            .kernel
            .framebuffer
            .cpu()
            .map_err(KernelError::Dispatch)?
            .pixels
    {
        ctx.kernel
            .framebuffer
            .cpu_mut()
            .map_err(KernelError::Dispatch)?
            .pixels
            .copy_from_slice(&pixels);
        ctx.kernel.framebuffer.mark_dirty();
        ctx.kernel
            .display_sync
            .mark_pushed(ctx.kernel.framebuffer.frame_counter);
        ctx.kernel.display_sync.count_direct_frame();
    }
    Ok(())
}

fn publish_surface(ctx: &mut CallCtx<'_>, record: SurfaceRecord) -> Result<(), KernelError> {
    if record.primary && record.pixels != SYNTHETIC_FRAMEBUFFER_BASE {
        let panel = panel_record(ctx);
        let source = (0, 0, record.width, record.height);
        let visible = (0, 0, panel.width, panel.height);
        copy_rect(ctx, record, source, panel, visible)?;
    }
    publish_framebuffer(ctx)
}

fn forget_primary_lock(ctx: &mut CallCtx<'_>, pixels: u32) {
    let clock = &mut ctx.kernel.framebuffer.directdraw;
    clock.primary_locks.remove(&pixels);
    clock.paced_primary_locks.remove(&pixels);
    if pixels == SYNTHETIC_FRAMEBUFFER_BASE {
        clock.main_panel_lock = false;
        clock.panel_boundary_seen = false;
    }
}

fn surface_unlock(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .framebuffer
        .directdraw
        .overlay
        .is_some_and(|overlay| overlay.surface == object)
    {
        publish_framebuffer(ctx)?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let record = this_surface(ctx)?.unwrap_or_else(|| panel_record(ctx));
    if record.primary {
        let paced = ctx
            .kernel
            .framebuffer
            .directdraw
            .paced_primary_locks
            .contains(&record.pixels)
            || ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some();
        if paced {
            if let Some(outcome) = wait_display(ctx, None)? {
                return Ok(outcome);
            }
        }
        publish_surface(ctx, record)?;
        ctx.kernel.framebuffer.presentation_stats.record_present();
        forget_primary_lock(ctx, record.pixels);
        let clock = &mut ctx.kernel.framebuffer.directdraw;
        if paced {
            clock.last_present = Some(std::time::Instant::now());
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `Blt(LPRECT dst, LPDIRECTDRAWSURFACE src, LPRECT srcRect, DWORD flags,
/// LPDDBLTFX fx)` — the last two arrive on the stack.
///
/// Color fills and RGB565 copies use the existing paths. Differently sized
/// rectangles request a stretch, including the 2× present of VGA CE games.
fn surface_blt(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dest_rect = ctx.arg_u32(1)?;
    let source = ctx.arg_u32(2)?;
    let source_rect = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    let fx = ctx.arg_u32(5)?;
    let Some(dest) = this_surface(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let target = read_blt_rect(ctx, dest_rect, dest);
    let dest_area = clip_rect(target, dest);
    if flags & 0x0000_0400 != 0 {
        // DDBLT_COLORFILL. dwFillColor is the third DWORD of CE's
        // DDBLTFX, after dwSize and dwROP.
        let colour = if fx != 0 {
            ctx.cpu.read_u32_le(fx + 8).unwrap_or(0) as u16
        } else {
            0
        };
        fill_rect(ctx, dest, dest_area, colour)?;
    } else if let Some(src) = surface_record(ctx, source) {
        let source = read_blt_rect(ctx, source_rect, src);
        if (source.2 - source.0, source.3 - source.1) == (target.2 - target.0, target.3 - target.1)
        {
            copy_rect(ctx, src, clip_rect(source, src), dest, dest_area)?;
        } else {
            stretch_rect(ctx, src, source, dest, target)?;
        }
    }
    let object = ctx.arg_u32(0)?;
    if dest.primary
        || ctx
            .kernel
            .framebuffer
            .directdraw
            .overlay
            .is_some_and(|overlay| overlay.surface == object)
    {
        publish_surface(ctx, dest)?;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

type BltRect = (i64, i64, i64, i64);

fn read_blt_rect(ctx: &mut CallCtx<'_>, rect: u32, surface: SurfaceRecord) -> BltRect {
    let whole = (0, 0, i64::from(surface.width), i64::from(surface.height));
    let mut bytes = [0u8; 16];
    if rect == 0 || ctx.cpu.read_mem_into(rect, &mut bytes).is_err() {
        return whole;
    }
    let word = |i: usize| {
        i64::from(i32::from_le_bytes(
            bytes[i * 4..i * 4 + 4].try_into().unwrap(),
        ))
    };
    (word(0), word(1), word(2), word(3))
}

fn clip_rect((left, top, right, bottom): BltRect, surface: SurfaceRecord) -> (u32, u32, u32, u32) {
    let width = i64::from(surface.width);
    let height = i64::from(surface.height);
    let left = left.clamp(0, width);
    let top = top.clamp(0, height);
    (
        left as u32,
        top as u32,
        right.clamp(left, width) as u32,
        bottom.clamp(top, height) as u32,
    )
}

/// A `RECT` clamped to a surface, or the whole surface when NULL.
fn read_rect(ctx: &mut CallCtx<'_>, rect: u32, surface: SurfaceRecord) -> (u32, u32, u32, u32) {
    clip_rect(read_blt_rect(ctx, rect, surface), surface)
}

fn fill_rect(
    ctx: &mut CallCtx<'_>,
    surface: SurfaceRecord,
    (left, top, right, bottom): (u32, u32, u32, u32),
    colour: u16,
) -> Result<(), KernelError> {
    if right <= left || bottom <= top {
        return Ok(());
    }
    let row = vec![colour.to_le_bytes(); (right - left) as usize].concat();
    for y in top..bottom {
        ctx.cpu
            .write_mem(surface.pixels + y * surface.pitch + left * 2, &row)?;
    }
    Ok(())
}

fn copy_rect(
    ctx: &mut CallCtx<'_>,
    src: SurfaceRecord,
    (sl, st, sr, sb): (u32, u32, u32, u32),
    dest: SurfaceRecord,
    (dl, dt, dr, db): (u32, u32, u32, u32),
) -> Result<(), KernelError> {
    if src.pixels == dest.pixels && (sl, st) == (dl, dt) {
        return Ok(());
    }
    let width = (sr.saturating_sub(sl)).min(dr.saturating_sub(dl));
    let height = (sb.saturating_sub(st)).min(db.saturating_sub(dt));
    if width == 0 || height == 0 {
        return Ok(());
    }
    let mut row = vec![0u8; width as usize * 2];
    for y in 0..height {
        ctx.cpu
            .read_mem_into(src.pixels + (st + y) * src.pitch + sl * 2, &mut row)?;
        ctx.cpu
            .write_mem(dest.pixels + (dt + y) * dest.pitch + dl * 2, &row)?;
    }
    Ok(())
}

/// Nearest-neighbor RGB565 stretch. Clip in destination space without
/// changing the scale or origin of the requested mapping.
fn stretch_rect(
    ctx: &mut CallCtx<'_>,
    src: SurfaceRecord,
    source: BltRect,
    dest: SurfaceRecord,
    target: BltRect,
) -> Result<(), KernelError> {
    stretch_rect_into(ctx, src, source, dest, target, None)
}

fn stretch_rect_into(
    ctx: &mut CallCtx<'_>,
    src: SurfaceRecord,
    (sl, st, sr, sb): BltRect,
    dest: SurfaceRecord,
    (dl, dt, dr, db): BltRect,
    mut composed: Option<&mut [u8]>,
) -> Result<(), KernelError> {
    if sr <= sl || sb <= st || dr <= dl || db <= dt {
        return Ok(());
    }
    let sample = |pixel: i64, start: i64, extent: i64, dst_start: i64, dst_extent: i64| {
        start + (((pixel - dst_start) as u64 * extent as u64) / dst_extent as u64) as i64
    };
    let columns: Vec<_> = (dl.max(0)..dr.min(i64::from(dest.width)))
        .filter_map(|x| {
            let sx = sample(x, sl, sr - sl, dl, dr - dl);
            (0..i64::from(src.width))
                .contains(&sx)
                .then_some((x as u32, sx as u32))
        })
        .collect();
    let rows: Vec<_> = (dt.max(0)..db.min(i64::from(dest.height)))
        .filter_map(|y| {
            let sy = sample(y, st, sb - st, dt, db - dt);
            (0..i64::from(src.height))
                .contains(&sy)
                .then_some((y as u32, sy as u32))
        })
        .collect();
    let (Some(&(left, first_x)), Some(&(_, last_x)), Some(&(_, first_y)), Some(&(_, last_y))) =
        (columns.first(), columns.last(), rows.first(), rows.last())
    else {
        return Ok(());
    };
    let source_bytes = ((last_x - first_x + 1) * 2) as usize;
    let mut input = vec![0; source_bytes];
    // A stretch in place can overwrite source rows before they are sampled.
    let snapshot = if composed.is_none() && src.pixels == dest.pixels {
        let mut pixels = vec![0; source_bytes * (last_y - first_y + 1) as usize];
        for (row, y) in pixels.chunks_exact_mut(source_bytes).zip(first_y..=last_y) {
            ctx.cpu
                .read_mem_into(src.pixels + y * src.pitch + first_x * 2, row)?;
        }
        Some(pixels)
    } else {
        None
    };
    let mut output = vec![0; columns.len() * 2];
    let mut previous = None;
    for (y, sy) in rows {
        if previous != Some(sy) {
            let row = if let Some(pixels) = &snapshot {
                let offset = (sy - first_y) as usize * source_bytes;
                &pixels[offset..offset + source_bytes]
            } else {
                ctx.cpu
                    .read_mem_into(src.pixels + sy * src.pitch + first_x * 2, &mut input)?;
                &input
            };
            for (pixel, &(_, sx)) in output.chunks_exact_mut(2).zip(&columns) {
                let offset = (sx - first_x) as usize * 2;
                pixel.copy_from_slice(&row[offset..offset + 2]);
            }
            previous = Some(sy);
        }
        let offset = y * dest.pitch + left * 2;
        if let Some(pixels) = composed.as_deref_mut() {
            let offset = offset as usize;
            pixels[offset..offset + output.len()].copy_from_slice(&output);
        } else {
            ctx.cpu.write_mem(dest.pixels + offset, &output)?;
        }
    }
    Ok(())
}

/// Copy an explicit back buffer and publish on the modeled display cadence.
/// DDFLIP_NOVSYNC allows a caller to opt out of the presentation wait.
fn surface_flip(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(2)? & 8 == 0 || ctx.kernel.framebuffer.directdraw.frame_rate_limit.is_some() {
        if let Some(outcome) = wait_display(ctx, None)? {
            return Ok(outcome);
        }
    }
    let object = ctx.arg_u32(0)?;
    let override_surface = ctx.arg_u32(1)?;
    let back = flip_backbuffer(ctx, object);
    if let Some(back) = back {
        if override_surface != 0 && override_surface != back {
            return Ok(DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS));
        }
    }
    let dest = this_surface(ctx)?.unwrap_or_else(|| panel_record(ctx));
    if let Some(src) = surface_record(ctx, back.unwrap_or(override_surface)) {
        if back.is_some() {
            let bytes = dest.pitch.checked_mul(dest.height).ok_or_else(|| {
                KernelError::Dispatch("DirectDraw flip surface size overflow".into())
            })?;
            let front_pixels = ctx.cpu.read_mem(dest.pixels, bytes)?;
            let back_pixels = ctx.cpu.read_mem(src.pixels, bytes)?;
            ctx.cpu.write_mem(dest.pixels, &back_pixels)?;
            ctx.cpu.write_mem(src.pixels, &front_pixels)?;
        } else {
            let area = (0, 0, dest.width, dest.height);
            copy_rect(ctx, src, (0, 0, src.width, src.height), dest, area)?;
        }
    }
    publish_surface(ctx, dest)?;
    ctx.kernel.framebuffer.presentation_stats.record_present();
    ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn surface_ce_flip_or_legacy_blt_fast(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(3)?;
    let dest = this_surface(ctx)?;
    let x = ctx.arg_u32(1)?;
    let y = ctx.arg_u32(2)?;
    if surface_record(ctx, source).is_some()
        && dest.is_some_and(|d| x < d.width && y < d.height)
        && ctx.arg_u32(5)? & !0xf == 0
    {
        let object = ctx.arg_u32(0)?;
        let table = ctx.cpu.read_u32_le(object)?;
        write_vtable(ctx, table, &SURFACE5_METHODS)?;
        return surface_blt_fast(ctx);
    }
    surface_flip(ctx)
}

/// Retained BltFast uses DWORD x/y, source, source RECT and flags. Its
/// slot 7 is the compact header's Flip; preserve the argument layouts.
fn surface_blt_fast(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some(dest) = this_surface(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    let source = ctx.arg_u32(3)?;
    let Some(src) = surface_record(ctx, source) else {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    };
    let x = ctx.arg_u32(1)?;
    let y = ctx.arg_u32(2)?;
    let rect = ctx.arg_u32(4)?;
    let area = read_rect(ctx, rect, src);
    let width = area.2 - area.0;
    let height = area.3 - area.1;
    if x < dest.width && y < dest.height {
        let target = (
            x,
            y,
            x.saturating_add(width).min(dest.width),
            y.saturating_add(height).min(dest.height),
        );
        copy_rect(ctx, src, area, dest, target)?;
        if dest.primary {
            publish_surface(ctx, dest)?;
        }
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::{
        pixel_format_bytes, surface_desc_bytes, CLIPPER_METHODS, DDRAW_METHODS, PALETTE_METHODS,
        SURFACE_METHODS,
    };

    #[test]
    fn palette_and_clipper_round_trip() {
        use crate::bluetooth::tests::{call, setup};
        use pocket_cpu::Cpu;
        use pocket_kernel::DispatchOutcome::ReturnedR0;
        let (mut cpu, mut k, mut d) = setup();
        // The Bluetooth fixture maps only the argument buffers and stack.
        // DirectDraw also writes COM vtables and private words to the guest heap.
        cpu.map_region(
            0x5000_0000,
            0x10000,
            pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
        )
        .unwrap();
        macro_rules! invoke {
            ($name:expr,$args:expr,$want:expr) => {
                assert_eq!(
                    call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, &$args),
                    ReturnedR0($want)
                )
            };
        }
        cpu.write_mem(0x1200, &[1, 2, 3, 4]).unwrap();
        invoke!("ddraw_create_palette", [0, 4, 0, 0x1100, 0], 0);
        let p = cpu.read_u32_le(0x1100).unwrap();
        assert_ne!(p, 0);
        invoke!("palette_set_entries", [p, 0, 255, 1, 0x1200], 0);
        invoke!("palette_get_entries", [p, 0, 255, 2, 0x1204], 0x8007_0057);
        invoke!("palette_get_entries", [p, 0, 255, 1, 0x1204], 0);
        assert_eq!(cpu.read_mem(0x1204, 4).unwrap(), [1, 2, 3, 4]);
        cpu.write_mem(0x1100, &0u32.to_le_bytes()).unwrap();
        invoke!("ddraw_create_clipper", [0, 0, 0x1100, 0], 0);
        let c = cpu.read_u32_le(0x1100).unwrap();
        assert_ne!(c, 0);
        invoke!("clipper_set_hwnd", [c, 0, 0x1234], 0);
        invoke!("clipper_get_hwnd", [c, 0x1100], 0);
        assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0x1234);
    }

    #[test]
    fn compact_caps_and_overlay_preserve_the_primary_surface() {
        use super::*;
        use crate::bluetooth::tests::{call, setup};
        use pocket_cpu::Cpu;

        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.write_mem(0x1100, &112u32.to_le_bytes()).unwrap();
        kernel
            .dynamic_exports
            .entry(FAKE_MODULE_HANDLE)
            .or_default()
            .insert("ddraw_get_caps".into(), 0x7000_1000);
        cpu.write_mem(0x1800, &0x1900u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1900 + 9 * 4, &0x7000_1000u32.to_le_bytes())
            .unwrap();
        cpu.write_mem(0x1200, &[0; 112]).unwrap();
        cpu.write_mem(0x1170, &[0x7f; 4]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "ddraw_get_caps",
                &[0x1800, 0x1100, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 112);
        assert_eq!(
            cpu.read_u32_le(0x1210).unwrap() & (CE_BACKBUFFER | CE_FLIP),
            CE_BACKBUFFER | CE_FLIP
        );
        assert_eq!(cpu.read_u32_le(0x1148).unwrap(), 0x8000_0001);
        assert_eq!(cpu.read_mem(0x1170, 4).unwrap(), [0x7f; 4]);

        let primary = SurfaceRecord {
            pixels: SYNTHETIC_FRAMEBUFFER_BASE,
            width: kernel.framebuffer.width,
            height: kernel.framebuffer.height,
            pitch: kernel.framebuffer.stride_bytes(),
            primary: true,
        };
        let overlay = SurfaceRecord {
            pixels: 0x1400,
            width: 1,
            height: 1,
            pitch: 2,
            primary: false,
        };
        for (addr, surface) in [(0x1200, primary), (0x1300, overlay)] {
            cpu.write_mem(
                addr + 4,
                &surface.private_words().map(u32::to_le_bytes).concat(),
            )
            .unwrap();
        }
        let invoke =
            |cpu: &mut pocket_cpu::stub::StubCpu,
             kernel: &mut pocket_kernel::KernelState,
             dispatcher: &mut WinCeDispatcher,
             name,
             args: &[u32]| { call(cpu, kernel, dispatcher, "coredll.dll", name, args) };
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "surface_get_dc",
                &[0x1300, 0x1600]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let dc = cpu.read_u32_le(0x1600).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "SetPixel",
                &[dc, 0, 0, 0xff00]
            ),
            DispatchOutcome::ReturnedR0(0xff00)
        );
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "surface_release_dc",
                &[0x1300, dc]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1400, 2).unwrap(), [0xe0, 0x07]);
        assert!(kernel.gdi.dc(dc).is_none());
        cpu.write_mem(0x1500, &[0u32, 0, 1, 1].map(u32::to_le_bytes).concat())
            .unwrap();
        for (flags, expected) in [(0x400, [0xe0, 0x07]), (0x20, [0, 0])] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "surface_update_overlay",
                    &[0x1300, 0, 0x1200, 0x1500, flags, 0]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(kernel.framebuffer.cpu().unwrap().pixels[..2], expected);
            assert_eq!(cpu.read_mem(SYNTHETIC_FRAMEBUFFER_BASE, 2).unwrap(), [0, 0]);
        }
    }

    #[test]
    fn rgb565_stretch_preserves_sampling_when_destination_is_clipped() {
        use super::*;
        use pocket_cpu::{stub::StubCpu, Cpu, Prot};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(0x1000, &[1, 0, 2, 0, 3, 0, 4, 0]).unwrap();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("surface_blt".into()),
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let src = SurfaceRecord {
            pixels: 0x1000,
            width: 2,
            height: 2,
            pitch: 4,
            primary: false,
        };
        let dest = SurfaceRecord {
            pixels: 0x1100,
            width: 4,
            height: 4,
            pitch: 8,
            primary: false,
        };
        stretch_rect(&mut ctx, src, (0, 0, 2, 2), dest, (-1, -1, 3, 3)).unwrap();
        assert_eq!(
            ctx.cpu.read_mem(0x1100, 32).unwrap(),
            [
                1, 0, 2, 0, 2, 0, 0, 0, 3, 0, 4, 0, 4, 0, 0, 0, 3, 0, 4, 0, 4, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0
            ]
        );
    }

    #[test]
    fn vertical_blank_retries_preserve_arguments_and_really_wait() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let thunk = Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("ddraw_wait_for_vertical_blank".into()),
            friendly_name: None,
        };
        cpu.write_reg(ArmReg::R0, FAKE_DDRAW).unwrap();
        cpu.write_reg(ArmReg::R1, 1).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let started = std::time::Instant::now();
        for _ in 0..4 {
            loop {
                match ddraw_wait_for_vertical_blank(&mut ctx).unwrap() {
                    DispatchOutcome::JumpTo(pc) => {
                        assert_eq!(pc, thunk.thunk_va);
                        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), FAKE_DDRAW);
                        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 1);
                        assert_eq!(ctx.kernel.framebuffer.directdraw.pending.len(), 1);
                    }
                    DispatchOutcome::ReturnedR0(0) => break,
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
        }
        assert!(started.elapsed() >= pocket_kernel::framebuffer::DirectDrawTiming::PERIOD * 3);
        // A completed explicit wait pays for the following presentation once.
        ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
        assert_eq!(wait_display(&mut ctx, None).unwrap(), None);
        assert!(ctx.kernel.framebuffer.directdraw.recent_blank.is_empty());
        assert!(wait_display(&mut ctx, None).unwrap().is_some());
        ctx.cpu.write_reg(ArmReg::R1, 2).unwrap();
        assert_eq!(
            ddraw_wait_for_vertical_blank(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0x80070057)
        );
    }

    #[test]
    fn user_frame_cap_survives_vblank_credit_and_cooperative_reentry() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        use std::time::{Duration, Instant};
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let thunk = Thunk {
            thunk_va: 0x70002000,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("surface_flip".into()),
            friendly_name: None,
        };
        cpu.write_reg(ArmReg::Sp, 0x4000).unwrap();
        cpu.write_reg(ArmReg::R2, 8).unwrap(); // DDFLIP_NOVSYNC
        let anchor = Instant::now() + Duration::from_secs(60);
        let clock = &mut kernel.framebuffer.directdraw;
        clock.frame_rate_limit = Some(20);
        clock.last_present = Some(anchor);
        clock.recent_blank.insert(0, Instant::now());
        let key = (0, thunk.thunk_va, 0x4000);
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        for _ in 0..2 {
            assert_eq!(
                surface_flip(&mut ctx).unwrap(),
                DispatchOutcome::JumpTo(thunk.thunk_va)
            );
            assert_eq!(
                ctx.kernel.framebuffer.directdraw.pending[&key],
                anchor + Duration::from_millis(50)
            );
            assert_eq!(ctx.cpu.read_reg(ArmReg::R2).unwrap(), 8);
        }
        // Completing the original deadline consumes the vblank credit once.
        ctx.kernel
            .framebuffer
            .directdraw
            .pending
            .insert(key, Instant::now() - Duration::from_secs(1));
        assert_eq!(wait_display(&mut ctx, None).unwrap(), None);
        assert!(!ctx
            .kernel
            .framebuffer
            .directdraw
            .recent_blank
            .contains_key(&0));
        assert!(ctx.kernel.framebuffer.directdraw.pending.is_empty());
    }

    #[test]
    fn retained_primary_publishes_only_at_owner_boundaries() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        // Exercise lock ownership independently of host time and worker scheduling.
        kernel.framebuffer.directdraw.frame_rate_limit = Some(0);
        let thunk = Thunk {
            thunk_va: 0x70002000,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("surface_lock".into()),
            friendly_name: None,
        };
        cpu.write_reg(ArmReg::R0, FAKE_SURFACE).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        surface_lock(&mut ctx).unwrap();
        ctx.cpu
            .write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &[0xff, 0xff])
            .unwrap();

        let before = ctx.kernel.framebuffer.frame_counter;
        let check = |ctx: &mut CallCtx<'_>, expected| {
            assert_eq!(crate::gx::publish_held_framebuffer(ctx).unwrap(), None);
            assert_eq!(ctx.kernel.framebuffer.frame_counter, expected);
        };
        check(&mut ctx, before);
        ctx.kernel.current_thread = 1;
        check(&mut ctx, before);
        ctx.kernel.current_thread = 0;
        check(&mut ctx, before + 1);
        check(&mut ctx, before + 1);
        assert!(ctx
            .kernel
            .framebuffer
            .directdraw
            .primary_locks
            .contains(&SYNTHETIC_FRAMEBUFFER_BASE));
        surface_unlock(&mut ctx).unwrap();
        assert!(ctx.kernel.framebuffer.directdraw.primary_locks.is_empty());
        assert!(!ctx.kernel.framebuffer.directdraw.main_panel_lock);
        assert!(!ctx.kernel.framebuffer.directdraw.panel_boundary_seen);
        ctx.kernel.current_thread = 1;
        surface_lock(&mut ctx).unwrap();
        ctx.kernel.current_thread = 0;
        for _ in 0..3 {
            check(&mut ctx, before + 1);
            assert!(!ctx.kernel.framebuffer.directdraw.panel_boundary_seen);
        }
        ctx.kernel.current_thread = 1;
        surface_unlock(&mut ctx).unwrap();
        ctx.kernel.current_thread = 0;
        let before = ctx.kernel.framebuffer.frame_counter;
        surface_lock(&mut ctx).unwrap();
        ctx.cpu
            .write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &[0, 0])
            .unwrap();
        check(&mut ctx, before);
        check(&mut ctx, before + 1);
    }

    #[test]
    fn primary_unlock_defers_publication_until_the_display_deadline() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        let thunk = Thunk {
            thunk_va: 0x70002000,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("surface_unlock".into()),
            friendly_name: None,
        };
        cpu.write_reg(ArmReg::R0, FAKE_SURFACE).unwrap();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        surface_lock(&mut ctx).unwrap();
        ctx.cpu
            .write_mem(SYNTHETIC_FRAMEBUFFER_BASE, &[0xff, 0xff])
            .unwrap();
        ctx.kernel.framebuffer.directdraw.last_present = Some(std::time::Instant::now());
        let before = ctx.kernel.framebuffer.frame_counter;
        assert_eq!(
            surface_unlock(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(thunk.thunk_va)
        );
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before);
        assert!(!ctx.kernel.framebuffer.directdraw.primary_locks.is_empty());
        let key = (0, thunk.thunk_va, 0);
        ctx.kernel
            .framebuffer
            .directdraw
            .pending
            .insert(key, std::time::Instant::now());
        assert_eq!(
            surface_unlock(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
        assert!(ctx.kernel.framebuffer.directdraw.primary_locks.is_empty());
        // Static menu presents remain paced; pixel equality is not a clock.
        surface_lock(&mut ctx).unwrap();
        assert_eq!(
            surface_unlock(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(thunk.thunk_va)
        );
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
        // Readback locks are not full-frame presentations.
        ctx.kernel.framebuffer.directdraw.pending.clear();
        ctx.kernel.framebuffer.directdraw.primary_locks.clear();
        ctx.kernel
            .framebuffer
            .directdraw
            .paced_primary_locks
            .clear();
        ctx.cpu.write_reg(ArmReg::R3, 0x10).unwrap();
        surface_lock(&mut ctx).unwrap();
        assert_eq!(
            surface_unlock(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        ctx.cpu.write_reg(ArmReg::R3, 0).unwrap();
        let started = std::time::Instant::now();
        for _ in 0..4 {
            surface_lock(&mut ctx).unwrap();
            loop {
                match surface_unlock(&mut ctx).unwrap() {
                    DispatchOutcome::JumpTo(pc) => assert_eq!(pc, thunk.thunk_va),
                    DispatchOutcome::ReturnedR0(0) => break,
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        assert!(started.elapsed() >= pocket_kernel::framebuffer::DirectDrawTiming::PERIOD * 3);
        assert_eq!(ctx.kernel.framebuffer.frame_counter, before + 1);
    }

    #[test]
    fn offscreen_allocation_failure_returns_error_without_aliasing_panel() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.write_mem(0x1000, &124u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1004, &6u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1008, &240u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x100c, &320u32.to_le_bytes()).unwrap();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("CreateSurface".into()),
            friendly_name: None,
        };
        for handler in [
            ddraw_create_surface as crate::Handler,
            ddraw4_create_surface,
        ] {
            cpu.write_mem(0x1100, &0x12345678u32.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R1, 0x1000).unwrap();
            cpu.write_reg(ArmReg::R2, 0x1100).unwrap();
            assert_eq!(
                handler(&mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &thunk
                })
                .unwrap(),
                DispatchOutcome::ReturnedR0(0x8007_000e)
            );
            assert_eq!(cpu.read_u32_le(0x1100).unwrap(), 0);
        }
        cpu.write_mem(0x100c, &u32::MAX.to_le_bytes()).unwrap();
        assert_eq!(
            ddraw_create_surface(&mut CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk
            })
            .unwrap(),
            DispatchOutcome::ReturnedR0(0x8007_0057)
        );
    }

    #[test]
    fn enum_attached_keeps_the_back_buffer_alive_across_the_guest_callback() {
        use super::*;
        use crate::bluetooth::tests::{call, setup};
        use crate::guest_callbacks::WINCE;
        use pocket_cpu::{regs::ArmReg, Cpu};
        use DispatchOutcome::{JumpTo, ReturnedR0};

        for compact in [true, false] {
            let (mut cpu, mut kernel, mut dispatcher) = setup();
            kernel.framebuffer.resize(240, 400);
            cpu.map_region(0x5000_0000, 0x100000, Prot::READ | Prot::WRITE)
                .unwrap();
            kernel.heap = pocket_kernel::Heap::new(0x5000_0000, 0x100000);
            let exports = kernel
                .dynamic_exports
                .entry(FAKE_MODULE_HANDLE)
                .or_default();
            exports.insert(WINCE.continue_name.into(), 0x7000_0000);
            exports.insert("surface_enum_attached".into(), 0x7000_1000);
            let free = kernel.heap.free_bytes();
            macro_rules! invoke {
                ($name:expr, $args:expr) => {
                    call(
                        &mut cpu,
                        &mut kernel,
                        &mut dispatcher,
                        "coredll.dll",
                        $name,
                        &$args,
                    )
                };
            }
            let (create, size, count, caps, flags, back_flags) = if compact {
                (
                    "ddraw_create_surface",
                    108u32,
                    24,
                    100,
                    CE_PRIMARY_FLIP,
                    CE_BACKBUFFER | CE_FLIP,
                )
            } else {
                (
                    "ddraw4_create_surface",
                    124,
                    20,
                    104,
                    PRIMARY_FLIP_CAPS,
                    DDSCAPS_BACKBUFFER | DDSCAPS_FLIP,
                )
            };
            for (offset, value) in [(0, size), (4, 1 | DDSD_BACKBUFFERCOUNT), (caps, flags)] {
                cpu.write_mem(0x1100 + offset, &value.to_le_bytes())
                    .unwrap();
            }
            assert_eq!(
                invoke!(create, [0, 0x1100, 0x1000, 0]),
                ReturnedR0(DDERR_INVALIDPARAMS)
            );
            assert_eq!(kernel.heap.free_bytes(), free);
            cpu.write_mem(0x1100 + count, &1u32.to_le_bytes()).unwrap();
            assert_eq!(invoke!(create, [0, 0x1100, 0x1000, 0]), ReturnedR0(0));
            let front = cpu.read_u32_le(0x1000).unwrap();
            assert_eq!(
                invoke!("surface_enum_attached", [front, 0, 0]),
                ReturnedR0(DDERR_INVALIDPARAMS)
            );
            assert_eq!(
                invoke!("surface_enum_attached", [front, 123, 0x1234]),
                JumpTo(0x1234)
            );
            let back = cpu.read_reg(ArmReg::R0).unwrap();
            let desc = cpu.read_reg(ArmReg::R1).unwrap();
            assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 123);
            assert_eq!(cpu.read_u32_le(desc).unwrap(), size);
            assert_eq!(cpu.read_u32_le(desc + caps).unwrap(), back_flags);
            assert_eq!(cpu.read_u32_le(desc + 16).unwrap(), 480);
            assert_eq!(cpu.read_u32_le(desc + 8).unwrap(), 400);
            assert_eq!(cpu.read_u32_le(desc + 12).unwrap(), 240);
            assert_eq!(invoke!("surface_release", [front]), ReturnedR0(0));
            assert_eq!(
                invoke!(WINCE.continue_name, [u32::from(compact)]),
                JumpTo(0x7000_0000)
            );
            assert_eq!(invoke!("surface_enum_attached", []), ReturnedR0(0));
            assert_eq!(
                invoke!("surface_enum_attached", [back, 0, 0x1234]),
                ReturnedR0(0)
            );
            assert_eq!(invoke!("surface_release", [back]), ReturnedR0(0));
            assert_eq!(kernel.heap.free_bytes(), free);
        }
    }

    #[test]
    fn retained_flip_chain_publishes_back_buffer_and_releases_both_surfaces() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        kernel.framebuffer.resize(320, 240);
        kernel.registry.set_volatile_value(
            r"HKLM\System\Platform",
            "PlatformType",
            pocket_kernel::registry::RegistryValue::Sz("Gizmondo Terminal".into()),
        );
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x7000_0000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: pocket_pe::ImportBinding::Name("surface_flip".into()),
            friendly_name: None,
        };
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x5000_0000, 0x100000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x5000_0000, 0x100000);
        kernel.dynamic_exports.insert(
            FAKE_MODULE_HANDLE,
            SURFACE5_METHODS
                .iter()
                .enumerate()
                .map(|(i, name)| (name.to_string(), 0x70001000 + i as u32 * 16))
                .collect(),
        );
        let invoke = |cpu: &mut StubCpu,
                      kernel: &mut pocket_kernel::KernelState,
                      handler: crate::Handler,
                      args: [u32; 4]| {
            for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .zip(args)
            {
                cpu.write_reg(reg, value).unwrap();
            }
            handler(&mut CallCtx {
                cpu,
                kernel,
                thunk: &thunk,
            })
            .unwrap()
        };
        let free = kernel.heap.free_bytes();
        let mut desc = [0u8; 124];
        for (offset, value) in [
            (0, 124u32),
            (4, 1 | DDSD_BACKBUFFERCOUNT),
            (20, 1),
            (104, PRIMARY_FLIP_CAPS),
        ] {
            desc[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        cpu.write_mem(0x1100, &desc).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                ddraw4_create_surface,
                [0, 0x1100, 0x1000, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let front = cpu.read_u32_le(0x1000).unwrap();
        cpu.write_mem(0x1200, &IID_SURFACE_CE).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                surface_qi,
                [front, 0x1200, 0x1004, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1004).unwrap(), front);
        let table = cpu.read_u32_le(front).unwrap();
        assert_eq!(
            cpu.read_u32_le(table + 12 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_get_attached"]
        );
        assert_eq!(
            invoke(&mut cpu, &mut kernel, surface_release, [front, 0, 0, 0]),
            DispatchOutcome::ReturnedR0(1)
        );
        cpu.write_mem(0x1210, &DDSCAPS_BACKBUFFER.to_le_bytes())
            .unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                surface_get_attached,
                [front, 0x1210, 0x1008, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let back = cpu.read_u32_le(0x1008).unwrap();
        assert_eq!(
            invoke(&mut cpu, &mut kernel, surface_lock, [back, 0, 0x1300, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        let back_pixels = cpu.read_u32_le(0x1324).unwrap();
        assert_eq!(cpu.read_u32_le(0x1310).unwrap(), 642);
        let front_pixels = cpu.read_u32_le(front + 8).unwrap();
        assert_ne!(front_pixels, SYNTHETIC_FRAMEBUFFER_BASE);
        let row_one = [0x00, 0xf8];
        cpu.write_mem(back_pixels + 640, &[0xff, 0xff]).unwrap();
        cpu.write_mem(back_pixels + 642, &row_one).unwrap();
        assert_ne!(back_pixels, SYNTHETIC_FRAMEBUFFER_BASE);
        let old_front = [0x1f, 0];
        let new_front = [0xe0, 0x07];
        cpu.write_mem(front_pixels, &old_front).unwrap();
        cpu.write_mem(back_pixels, &new_front).unwrap();
        assert_eq!(
            invoke(&mut cpu, &mut kernel, surface_flip, [front, 0, 8, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(back_pixels, 2).unwrap(), old_front);
        let pixels = &kernel.framebuffer.resident_cpu().unwrap().pixels;
        assert_eq!(&pixels[..2], &new_front);
        assert_eq!(&pixels[640..642], &row_one);
        assert_eq!(
            invoke(&mut cpu, &mut kernel, surface_release, [front, 0, 0, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(back + SURFACE_REFCOUNT).unwrap(), 1);
        assert_eq!(
            invoke(&mut cpu, &mut kernel, surface_release, [back, 0, 0, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.heap.free_bytes(), free);
    }

    #[test]
    fn directdraw4_startup_keeps_ce_interfaces_and_surface_storage_distinct() {
        use super::*;
        use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu, Prot};
        use pocket_kernel::Thunk;
        use pocket_pe::ImportBinding;
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x5000_0000, 0x100000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x5000_0000, 0x100000);
        let exports = kernel
            .dynamic_exports
            .entry(FAKE_MODULE_HANDLE)
            .or_default();
        let mut address = 0x7000_1000u32;
        for name in DDRAW_METHODS
            .iter()
            .chain(DDRAW4_METHODS.iter())
            .chain(SURFACE_METHODS.iter())
            .chain(SURFACE4_METHODS.iter())
            .chain(SURFACE_COMPAT_METHODS.iter())
        {
            if !exports.contains_key(*name) {
                exports.insert((*name).into(), address);
                address += 16;
            }
        }
        let t = Thunk {
            thunk_va: 0x7000_0000,
            iat_va: 0x20000,
            dll: "ddraw.dll".into(),
            binding: ImportBinding::Name("DirectDrawCreate".into()),
            friendly_name: Some("DirectDrawCreate".into()),
        };
        let call = |cpu: &mut StubCpu,
                    kernel: &mut pocket_kernel::KernelState,
                    handler: crate::Handler,
                    args: [u32; 4]| {
            for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .zip(args)
            {
                cpu.write_reg(reg, value).unwrap();
            }
            assert_eq!(
                handler(&mut CallCtx {
                    cpu,
                    kernel,
                    thunk: &t
                })
                .unwrap(),
                DispatchOutcome::ReturnedR0(0)
            );
        };
        call(&mut cpu, &mut kernel, direct_draw_create, [0, 0x1000, 0, 0]);
        let ce = cpu.read_u32_le(0x1000).unwrap();
        let ce_table = cpu.read_u32_le(ce).unwrap();
        cpu.write_mem(0x1100, &IID_DDRAW4).unwrap();
        call(&mut cpu, &mut kernel, ddraw_qi, [ce, 0x1100, 0x1004, 0]);
        let dd4 = cpu.read_u32_le(0x1004).unwrap();
        let dd4_table = cpu.read_u32_le(dd4).unwrap();
        let cooperative =
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["ddraw_set_cooperative_level"];
        assert_eq!(cpu.read_u32_le(ce_table + 17 * 4).unwrap(), cooperative);
        assert_eq!(cpu.read_u32_le(dd4_table + 20 * 4).unwrap(), cooperative);
        assert_eq!(
            cpu.read_u32_le(dd4_table + 6 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["ddraw4_create_surface"]
        );
        // Replay SkyStriker's primary then 320x240 off-screen creation.
        call(
            &mut cpu,
            &mut kernel,
            ddraw_set_cooperative_level,
            [dd4, 0xdead0001, 8, 0],
        );
        let primary_desc = surface_desc2_bytes(320, 240, 640, 0, true);
        cpu.write_mem(0x1200, &primary_desc).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            ddraw4_create_surface,
            [dd4, 0x1200, 0x1008, 0],
        );
        let primary = cpu.read_u32_le(0x1008).unwrap();
        let offscreen_desc = surface_desc2_bytes(320, 240, 640, 0, false);
        cpu.write_mem(0x1200, &offscreen_desc).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            ddraw4_create_surface,
            [dd4, 0x1200, 0x100c, 0],
        );
        let offscreen = cpu.read_u32_le(0x100c).unwrap();
        cpu.write_mem(0x1100, &IID_SURFACE_CE).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            surface_qi,
            [offscreen, 0x1100, 0x1010, 0],
        );
        let ce_surface = cpu.read_u32_le(0x1010).unwrap();
        let (front, back, view) = {
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &t,
            };
            (
                surface_record(&mut ctx, primary).unwrap(),
                surface_record(&mut ctx, offscreen).unwrap(),
                surface_record(&mut ctx, ce_surface).unwrap(),
            )
        };
        assert!(front.primary);
        assert!(!back.primary);
        assert_eq!(
            back, view,
            "QueryInterface must share the off-screen pixels"
        );
        assert_ne!(front.pixels, back.pixels);
        assert_eq!((back.width, back.height, back.pitch), (320, 240, 640));
        let ce_surface_table = cpu.read_u32_le(ce_surface).unwrap();
        assert_eq!(
            cpu.read_u32_le(ce_surface_table + 19 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_lock"]
        );
        // Lock must respect both descriptor layouts and their buffer sizes.
        for (size, pointer_offset) in [(108u32, 32u32), (124, 36)] {
            cpu.write_mem(0x1300, &[0xa5; 128]).unwrap();
            cpu.write_mem(0x1300, &size.to_le_bytes()).unwrap();
            call(
                &mut cpu,
                &mut kernel,
                surface_lock,
                [ce_surface, 0, 0x1300, 0],
            );
            assert_eq!(cpu.read_u32_le(0x1300).unwrap(), size);
            assert_eq!(
                cpu.read_u32_le(0x1300 + pointer_offset).unwrap(),
                back.pixels
            );
            assert_eq!(cpu.read_u32_le(0x1300 + size).unwrap(), 0xa5a5a5a5);
        }
        assert_eq!(
            cpu.read_u32_le(ce_surface_table + 25 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_set_palette"]
        );

        // Replay the older DXPAK Surface5 path through the same IID.
        // A fresh view must select slot 25 Lock / slot 32 Unlock while
        // preserving pixels; the compact view above remains compact.
        call(
            &mut cpu,
            &mut kernel,
            surface_qi,
            [primary, 0x1100, 0x1014, 0],
        );
        let legacy = cpu.read_u32_le(0x1014).unwrap();
        let legacy_table = cpu.read_u32_le(legacy).unwrap();
        cpu.write_mem(0x1300, &surface_desc2_bytes(320, 240, 640, 0, true))
            .unwrap();
        call(
            &mut cpu,
            &mut kernel,
            surface_ce_palette_or_legacy_lock,
            [legacy, 0, 0x1300, 0x21],
        );
        assert_eq!(
            cpu.read_u32_le(legacy_table + 25 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_lock"]
        );
        assert_eq!(
            cpu.read_u32_le(legacy_table + 32 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_unlock"]
        );
        assert_eq!(cpu.read_u32_le(0x1324).unwrap(), front.pixels);
        assert_eq!(cpu.read_u32_le(0x1368).unwrap(), 0x200);
        assert!(kernel
            .framebuffer
            .directdraw
            .primary_locks
            .contains(&front.pixels));
        cpu.write_mem(front.pixels, &0xffffu16.to_le_bytes())
            .unwrap();
        let before = kernel.framebuffer.frame_counter;
        call(&mut cpu, &mut kernel, surface_unlock, [legacy, 0, 0, 0]);
        assert_eq!(kernel.framebuffer.frame_counter, before + 1);
        assert!(kernel.framebuffer.directdraw.primary_locks.is_empty());
        assert_eq!(
            &kernel.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0xffffu16.to_le_bytes()
        );

        // DXPAK callers may leave the Lock output uninitialized, including
        // on their first call. Select its ABI from the write-only Lock
        // arguments, then keep returning the fixed retained layout.
        call(
            &mut cpu,
            &mut kernel,
            surface_qi,
            [offscreen, 0x1100, 0x1018, 0],
        );
        let uninitialized = cpu.read_u32_le(0x1018).unwrap();
        cpu.write_reg(ArmReg::Sp, 0x1500).unwrap();
        cpu.write_mem(0x1500, &0u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1504, &0u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1300, &[0xa5; 128]).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            surface_ce_palette_or_legacy_lock,
            [uninitialized, 0, 0x1300, 0x20],
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 124);
        assert_eq!(cpu.read_u32_le(0x1324).unwrap(), back.pixels);
        assert_eq!(cpu.read_u32_le(0x137c).unwrap(), 0xa5a5a5a5);
        cpu.write_mem(0x1300, &[0x5a; 128]).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            surface_lock,
            [uninitialized, 0, 0x1300, 0x20],
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 124);
        assert_eq!(cpu.read_u32_le(0x1324).unwrap(), back.pixels);
        assert_eq!(cpu.read_u32_le(0x137c).unwrap(), 0x5a5a5a5a);

        call(
            &mut cpu,
            &mut kernel,
            surface_qi,
            [primary, 0x1100, 0x101c, 0],
        );
        let blit_view = cpu.read_u32_le(0x101c).unwrap();
        cpu.write_mem(back.pixels, &0x07e0u16.to_le_bytes())
            .unwrap();
        call(
            &mut cpu,
            &mut kernel,
            surface_ce_flip_or_legacy_blt_fast,
            [blit_view, 0, 0, offscreen],
        );
        assert_eq!(
            &kernel.framebuffer.resident_cpu().unwrap().pixels[..2],
            &0x07e0u16.to_le_bytes()
        );
        let table = cpu.read_u32_le(blit_view).unwrap();
        assert_eq!(
            cpu.read_u32_le(table + 7 * 4).unwrap(),
            kernel.dynamic_exports[&FAKE_MODULE_HANDLE]["surface_blt_fast"]
        );

        kernel.window_procs.insert(0xdead0001, 0x1000);
        call(
            &mut cpu,
            &mut kernel,
            ddraw_get_available_vid_mem,
            [ce, 0xdead0001, 8, 0x70001000],
        );
        kernel.framebuffer.directdraw.fullscreen_owner = Some((ce, 0xdead0001));
        cpu.write_mem(0x1404, &0xabcdef01u32.to_le_bytes()).unwrap();
        call(
            &mut cpu,
            &mut kernel,
            ddraw_get_available_vid_mem,
            [ce, 0, 8, 0x1404],
        );
        assert_eq!(kernel.framebuffer.directdraw.fullscreen_owner, None);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 0xabcdef01);
        kernel.framebuffer.directdraw.fullscreen_owner = Some((dd4, 0xdead0001));
        for args in [[dd4, 0, 8, 0x1404], [dd4, 0, 0x1404, 0xfffffff0]] {
            for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .zip(args)
            {
                cpu.write_reg(reg, value).unwrap();
            }
            assert_eq!(
                ddraw_get_available_vid_mem(&mut CallCtx {
                    cpu: &mut cpu,
                    kernel: &mut kernel,
                    thunk: &t
                })
                .unwrap(),
                DispatchOutcome::ReturnedR0(DDERR_INVALIDPARAMS)
            );
            assert_eq!(
                kernel.framebuffer.directdraw.fullscreen_owner,
                Some((dd4, 0xdead0001))
            );
            assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 0xabcdef01);
        }
        call(
            &mut cpu,
            &mut kernel,
            ddraw_get_available_vid_mem,
            [dd4, 0, 0x1400, 0x1404],
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 320 * 240 * 2 * 4);
        cpu.write_mem(0x1404, &0xabcdef01u32.to_le_bytes()).unwrap();
        // A genuine memory query may likewise have a null caps pointer.
        call(
            &mut cpu,
            &mut kernel,
            ddraw_get_available_vid_mem,
            [ce, 0, 0, 0x1404],
        );
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 320 * 240 * 2 * 4);
        call(
            &mut cpu,
            &mut kernel,
            ddraw_get_available_vid_mem,
            [ce, 0x1200, 0x1400, 0x1404],
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 320 * 240 * 2 * 4);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 320 * 240 * 2 * 4);
    }

    #[test]
    fn directdraw4_descriptor_and_retained_slots_match_the_older_abi() {
        use super::*;
        assert_eq!(slot(&DDRAW4_METHODS, "ddraw4_create_surface"), 6);
        assert_eq!(slot(&DDRAW4_METHODS, "ddraw_set_cooperative_level"), 20);
        assert_eq!(slot(&SURFACE4_METHODS, "surface_lock"), 25);
        assert_eq!(slot(&SURFACE4_METHODS, "surface_unlock"), 32);
        let bytes = surface_desc2_bytes(320, 240, 640, 0x78000000, false);
        let word = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        assert_eq!(word(0), 124);
        assert_eq!((word(8), word(12), word(16)), (240, 320, 640));
        assert_eq!(word(36), 0x78000000);
        assert_eq!(word(72), 32);
        assert_eq!(word(84), 16);
        assert_eq!(word(104), 0x40);
    }

    fn slot(table: &[&str], name: &str) -> usize {
        table.iter().position(|entry| *entry == name).unwrap()
    }

    /// Windows CE's `ddraw.h`, not the desktop one. Tower Bloxx calls
    /// every one of these by slot; the desktop order sends them
    /// elsewhere and the game faults before its first frame.
    #[test]
    fn the_vtables_follow_the_windows_ce_header() {
        assert_eq!(slot(&DDRAW_METHODS, "ddraw_create_clipper"), 3);
        assert_eq!(slot(&DDRAW_METHODS, "ddraw_create_surface"), 5);
        assert_eq!(slot(&DDRAW_METHODS, "ddraw_set_cooperative_level"), 17);
        assert_eq!(slot(&CLIPPER_METHODS, "clipper_set_hwnd"), 7);
        assert_eq!(slot(&SURFACE_METHODS, "surface_lock"), 19);
        assert_eq!(slot(&SURFACE_METHODS, "surface_unlock"), 26);
        assert_eq!(slot(&SURFACE_METHODS, "surface_blt"), 4);
        assert_eq!(slot(&PALETTE_METHODS, "palette_set_entries"), 5);
        // CE has no Compact, DuplicateSurface or Initialize anywhere.
        for table in [
            DDRAW_METHODS.as_slice(),
            PALETTE_METHODS.as_slice(),
            CLIPPER_METHODS.as_slice(),
            SURFACE_METHODS.as_slice(),
        ] {
            assert!(!table.iter().any(|name| name.ends_with("_initialize")));
        }
        assert!(!DDRAW_METHODS.contains(&"ddraw_compact"));
        assert!(!DDRAW_METHODS.contains(&"ddraw_duplicate_surface"));
    }

    #[test]
    fn the_surface_descriptor_uses_the_windows_ce_field_offsets() {
        let bytes = surface_desc_bytes(240, 320, 480, 0x7800_0000);
        let word =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(word(0), 108, "CE sizeof(DDSURFACEDESC)");
        assert_eq!(word(8), 320, "dwHeight");
        assert_eq!(word(12), 240, "dwWidth");
        assert_eq!(word(16), 480, "lPitch");
        assert_eq!(word(20), 2, "lXPitch — CE only, and what shifts lpSurface");
        assert_eq!(word(32), 0x7800_0000, "lpSurface");
        assert_eq!(word(68), 32, "ddpfPixelFormat.dwSize");
        assert_eq!(word(72), 0x40, "DDPF_RGB");
        assert_eq!(word(80), 16, "dwRGBBitCount");
        assert_eq!(word(84), 0xf800);
        assert_eq!(word(88), 0x07e0);
        assert_eq!(word(92), 0x001f);
        assert_eq!(word(104), 480 * 320, "dwSurfaceSize");
    }

    #[test]
    fn the_pixel_format_describes_rgb565() {
        let bytes = pixel_format_bytes();
        let word =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert_eq!(word(0), 32);
        assert_eq!(word(4), 0x40);
        assert_eq!(word(12), 16);
        assert_eq!((word(16), word(20), word(24)), (0xf800, 0x07e0, 0x001f));
    }
}
