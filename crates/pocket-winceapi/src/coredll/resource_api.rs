//! WinCE resource lookup, extraction, strings and resource bitmaps.

use super::*;

fn find_resource_entry<'a>(
    entries: &'a [ResourceEntry],
    ty: &ResourceKey,
    name: &ResourceKey,
) -> Option<&'a ResourceEntry> {
    // Keep existing exact matches first. Win32 resource lookup normalizes
    // named identifiers to uppercase; NFS requests NFS.ini from a satellite
    // whose resource compiler stored NFS.INI. Numeric IDs stay distinct.
    fn matches(actual: &ResourceKey, requested: &ResourceKey) -> bool {
        match (actual, requested) {
            (ResourceKey::Name(a), ResourceKey::Name(b)) => a.eq_ignore_ascii_case(b),
            _ => actual == requested,
        }
    }
    entries
        .iter()
        .find(|e| e.ty == *ty && e.name == *name)
        .or_else(|| {
            entries
                .iter()
                .find(|e| matches(&e.ty, ty) && matches(&e.name, name))
        })
}

/// Strict resource ownership for framework search-order decisions. The public
/// WinCE lookup below retains its established cross-module fallback.
pub(crate) fn lookup_resource_in_module(
    kernel: &KernelState,
    module: u32,
    ty: &ResourceKey,
    name: &ResourceKey,
) -> Option<(ResourceEntry, u32)> {
    if module != 0
        && module != PROCESS_INSTANCE_HANDLE
        && module != kernel.image_base
        && kernel.module_by_handle(module).is_none()
    {
        return None;
    }
    let (entries, base) = kernel.resource_scope(module);
    find_resource_entry(entries, ty, name).map(|entry| (entry.clone(), base))
}

/// Find a resource in the scope named by `hModule`, falling back to a
/// search across every loaded image.
///
/// Games are careless with the `hInstance` they pass here — a satellite
/// DLL's resource is often requested with the EXE's instance handle, or
/// with a handle from a `LoadLibraryW` we never saw — so a miss in the
/// nominal scope is not fatal. Returns the entry (cloned, so no borrow
/// of `ctx.kernel` outlives the lookup) together with the image base its
/// `data_rva` is relative to.
pub(crate) fn lookup_resource(
    kernel: &KernelState,
    hmodule: u32,
    ty: &ResourceKey,
    name: &ResourceKey,
) -> Option<(ResourceEntry, u32)> {
    let (scoped, scoped_base) = kernel.resource_scope(hmodule);
    if let Some(e) = find_resource_entry(scoped, ty, name) {
        return Some((e.clone(), scoped_base));
    }
    for (entries, base) in kernel.resource_scopes() {
        if let Some(e) = find_resource_entry(entries, ty, name) {
            return Some((e.clone(), base));
        }
    }
    None
}

/// Resolve the payload or native directory-entry address in a loaded image.
fn resource_at_address(kernel: &KernelState, addr: u32) -> Option<(u32, u32)> {
    for (entries, base) in kernel.resource_scopes() {
        let rva = addr.wrapping_sub(base);
        for entry in entries {
            if entry.data_rva == rva {
                return Some((addr, entry.size));
            }
            if let Some(leaf) = entry
                .native_leaves
                .iter()
                .find(|leaf| leaf.directory_entry_rva == rva || leaf.data_rva == rva)
            {
                return Some((base.wrapping_add(leaf.data_rva), leaf.size));
            }
        }
    }
    None
}

// ---------- Resources ----------
pub(crate) fn read_wide_resource_key(
    ctx: &mut CallCtx<'_>,
    raw: u32,
) -> Result<ResourceKey, KernelError> {
    if raw < 0x1_0000 {
        // MAKEINTRESOURCE encoding — low 16 bits are an integer ID.
        Ok(ResourceKey::Id(raw))
    } else {
        let mut name = String::new();
        let mut va = raw;
        for _ in 0..256 {
            let b = ctx.cpu.read_mem(va, 2)?;
            let cu = u16::from_le_bytes([b[0], b[1]]);
            if cu == 0 {
                break;
            }
            if let Some(c) = char::from_u32(cu as u32) {
                name.push(c);
            }
            va = va.wrapping_add(2);
        }
        Ok(ResourceKey::Name(name))
    }
}

// Some CE resource compilers emit the identifier zero as a UTF-16
// name. Prefer a real numeric ID in the normal module search order.
// Restrict the alias to the public API and the requested image.
fn find_public_resource(
    kernel: &KernelState,
    hmodule: u32,
    ty: &ResourceKey,
    name: &ResourceKey,
) -> Option<(ResourceEntry, u32)> {
    lookup_resource(kernel, hmodule, ty, name).or_else(|| {
        if *name != ResourceKey::Id(0) || !matches!(ty, ResourceKey::Name(_)) {
            return None;
        }
        let (entries, base) = kernel.resource_scope(hmodule);
        find_resource_entry(entries, ty, &ResourceKey::Name("0".into()))
            .map(|entry| (entry.clone(), base))
    })
}

pub(super) fn find_resource_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // FindResourceW(hModule, lpName, lpType)
    let hmod = ctx.arg_u32(0)?;
    let name_raw = ctx.arg_u32(1)?;
    let type_raw = ctx.arg_u32(2)?;
    let want_name = read_wide_resource_key(ctx, name_raw)?;
    let want_type = read_wide_resource_key(ctx, type_raw)?;
    if let Some((entry, base)) = find_public_resource(ctx.kernel, hmod, &want_type, &want_name) {
        let va = base.wrapping_add(entry.data_rva);
        log::trace!(
            "FindResourceW(name={want_name:?}, type={want_type:?}) -> 0x{va:08x} ({} bytes)",
            entry.size
        );
        return Ok(DispatchOutcome::ReturnedR0(va));
    }
    crate::startup_trace::note(format_args!(
        "FindResourceW {want_type:?}/{want_name:?} missing"
    ));
    log::trace!("FindResourceW(name={want_name:?}, type={want_type:?}) -> NULL");
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Extract a resource into a LocalFree-owned block. The legacy loader reads
/// the byte count at the start of the block before consuming the payload.
pub(super) fn extract_resource(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (path_ptr, name, kind) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let Some(path) = crate::guest_memory::text(ctx, path_ptr, 260)? else {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let name = read_wide_resource_key(ctx, name)?;
    let kind = read_wide_resource_key(ctx, kind)?;
    let file = match ctx.kernel.vfs.read_file_bytes(&path, 64 * 1024 * 1024) {
        Ok(file) => file,
        Err(error) => {
            set_thread_error(ctx, error);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let payload = match pocket_pe::file_resource(&file, &kind, &name) {
        Ok(Some(payload)) => payload,
        Ok(None) => {
            set_thread_error(ctx, 1814);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        Err(_) => {
            set_thread_error(ctx, 193);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let size = payload.len() as u32;
    let allocation = do_alloc(ctx, size + 4)?;
    if let DispatchOutcome::ReturnedR0(pointer) = allocation {
        if pointer != 0 {
            let write = ctx
                .cpu
                .write_mem(pointer, &size.to_le_bytes())
                .and_then(|()| ctx.cpu.write_mem(pointer + 4, payload));
            if let Err(error) = write {
                do_free(ctx, pointer);
                return Err(error.into());
            }
        }
    }
    Ok(allocation)
}

pub(super) fn load_resource(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // FindResourceW returns a payload VA. Native resource walkers also
    // pass the address of the PE directory's IMAGE_RESOURCE_DATA_ENTRY.
    let handle = ctx.arg_u32(1)?;
    let address = resource_at_address(ctx.kernel, handle).map_or(handle, |(payload, _)| payload);
    Ok(DispatchOutcome::ReturnedR0(address))
}

pub(super) fn lock_resource(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(h))
}

pub(super) fn sizeof_resource(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // SizeofResource(hModule, hResInfo) — hResInfo is the VA we
    // returned from FindResourceW. We look up by data_rva.
    let h = ctx.arg_u32(1)?;
    if let Some((_, size)) = resource_at_address(ctx.kernel, h) {
        return Ok(DispatchOutcome::ReturnedR0(size));
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// `HBITMAP LoadBitmapW(HINSTANCE hInstance, LPCWSTR lpBitmapName)` —
/// look the bitmap up in the PE's embedded resources, decode the
/// BITMAPINFO header + palette + pixel data into our internal RGB565
/// `Bitmap`, register it with the GDI state, and return the handle.
///
/// Pocket PC games typically ship 8-bpp paletted DIBs to save space;
/// we also handle 24-bpp BGR and 16-bpp RGB565/RGB555.
/// `HBITMAP SHLoadDIBitmap(LPCTSTR pszFileName)` — the Windows CE shell
/// helper used by older GAPI games for external BMP assets.
pub(super) fn sh_load_dibitmap(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let path_ptr = ctx.arg_u32(0)?;
    if path_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let path = String::from_utf16_lossy(&read_wstr(ctx, path_ptr, 260)?);
    // The CRT fopen() path resolver tries several WinCE installation paths
    // and, for relative paths, mounted-card basenames. A direct VFS lookup
    // alone can fail for Skystriker's data\menu.bmp even when fopen can
    // open the same file. Keep the fast path, then reuse fopen's resolver.
    let bytes = read_guest_file(ctx, &path).or_else(|| {
        let handle = open_cstr_path(ctx, &path, "rb");
        if handle == 0 {
            return None;
        }
        let loaded = (|| {
            let size = usize::try_from(ctx.kernel.vfs.size(handle)?).ok()?;
            let mut data = vec![0u8; size];
            let count = ctx.kernel.vfs.read(handle, &mut data)?;
            data.truncate(count);
            Some(data)
        })();
        // Closing the temporary CRT-style VFS handle is required even if
        // size/read failed; a bitmap is not an open FILE* in the guest.
        let _ = ctx.kernel.vfs.close(handle);
        if loaded.is_some() {
            log::debug!("SHLoadDIBitmap({path:?}) -> opened via fopen path fallback");
        }
        loaded
    });
    let Some(bytes) = bytes else {
        log::debug!("SHLoadDIBitmap({path:?}) -> NULL (file not found)");
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let decoded = match image::load_from_memory(&bytes) {
        Ok(image) => image.to_rgb8(),
        Err(error) => {
            log::debug!("SHLoadDIBitmap({path:?}) decode failed: {error}");
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let (width, height) = decoded.dimensions();
    let handle = register_rgb_bitmap(ctx, width, height, decoded.pixels().map(|p| p.0));
    log::debug!("SHLoadDIBitmap({path:?}) -> 0x{handle:08x} ({width}x{height})");
    Ok(DispatchOutcome::ReturnedR0(handle))
}

pub(crate) fn load_bitmap_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hinst = ctx.arg_u32(0)?;
    let name_raw = ctx.arg_u32(1)?;
    let want_name = read_wide_resource_key(ctx, name_raw)?;
    Ok(DispatchOutcome::ReturnedR0(load_bitmap_resource(
        ctx, hinst, &want_name, false,
    )?))
}

pub(super) fn load_bitmap_resource(
    ctx: &mut CallCtx<'_>,
    hinst: u32,
    want_name: &ResourceKey,
    shared: bool,
) -> Result<u32, KernelError> {
    const RT_BITMAP: ResourceKey = ResourceKey::Id(2);
    let (entry, base) = match lookup_resource(ctx.kernel, hinst, &RT_BITMAP, want_name) {
        Some(found) => found,
        None => {
            log::trace!("LoadBitmapW(name={want_name:?}) -> NULL (resource not found)");
            return Ok(0);
        }
    };
    let cache_key = (base, entry.data_rva);
    if shared {
        if let Some(&handle) = ctx.kernel.gdi.dialog_bitmaps.get(&cache_key) {
            if ctx.kernel.gdi.bitmap(handle).is_some() {
                return Ok(handle);
            }
        }
    }
    // Read the bitmap data straight out of the owning module's mapped image.
    let Some(va) = base.checked_add(entry.data_rva) else {
        return Ok(0);
    };
    if entry.size > 64 * 1024 * 1024 {
        return Ok(0);
    }
    let raw = ctx.cpu.read_mem(va, entry.size)?;
    let pixels_565 = match decode_dib_to_rgb565(&raw) {
        Some(p) => p,
        None => {
            log::trace!("LoadBitmapW({want_name:?}) -> NULL (unsupported DIB)");
            return Ok(0);
        }
    };
    let (w, h) = pixels_565.dims;
    let handle = ctx.kernel.gdi.create_compatible_bitmap(w, h);
    if let Some(b) = ctx.kernel.gdi.bitmap_mut(handle) {
        // Bitmap::new pre-allocates `w*h*2` bytes; just blit our
        // already-RGB565-converted image on top.
        debug_assert_eq!(b.pixels.len(), pixels_565.bytes.len());
        b.pixels.copy_from_slice(&pixels_565.bytes);
    }
    log::trace!(
        "LoadBitmapW(name={want_name:?}) -> handle 0x{handle:08x} ({}x{} from {} bytes)",
        w,
        h,
        entry.size
    );
    if shared {
        ctx.kernel.gdi.dialog_bitmaps.insert(cache_key, handle);
    }
    Ok(handle)
}

/// Decode a Windows DIB (`BITMAPINFOHEADER` + palette + pixels) into
/// a top-down RGB565 little-endian buffer of size `w*h*2`. Returns
/// `None` if the format is not yet implemented.
pub(super) fn decode_dib_to_rgb565(raw: &[u8]) -> Option<DecodedDib> {
    if raw.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    if header_size < 40 {
        return None;
    }
    let width = i32::from_le_bytes(raw[4..8].try_into().ok()?);
    let height_raw = i32::from_le_bytes(raw[8..12].try_into().ok()?);
    let _planes = u16::from_le_bytes(raw[12..14].try_into().ok()?);
    let bpp = u16::from_le_bytes(raw[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(raw[16..20].try_into().ok()?);
    let used_colors = u32::from_le_bytes(raw[32..36].try_into().ok()?);
    if width <= 0
        || height_raw == 0
        || compression != 0
        || u64::from(width as u32) * u64::from(height_raw.unsigned_abs())
            > pocket_kernel::imaging::MAX_IMAGE_PIXELS
    {
        return None;
    }
    let bottom_up = height_raw > 0;
    let height = height_raw.unsigned_abs();
    let width = width as u32;

    // Palette table sits right after the header. For paletted
    // formats the table size is `used_colors` (or 2^bpp if zero).
    let palette_entries = match bpp {
        1 | 4 | 8 => {
            if used_colors == 0 {
                1u32 << bpp
            } else {
                used_colors
            }
        }
        _ => 0,
    };
    let palette_off = header_size as usize;
    let pixels_off = palette_off + (palette_entries as usize) * 4;
    if pixels_off > raw.len() {
        return None;
    }
    // Palette is BGRX in DIB order.
    let mut palette = vec![0u16; palette_entries as usize];
    for (i, slot) in palette.iter_mut().enumerate() {
        let p = palette_off + i * 4;
        *slot = bgrx_to_rgb565(raw[p], raw[p + 1], raw[p + 2]);
    }

    // Each row is padded to a 4-byte boundary.
    let row_bytes = match bpp {
        1 => width.div_ceil(8),
        4 => width.div_ceil(2),
        8 => width,
        16 => width * 2,
        24 => width * 3,
        32 => width * 4,
        _ => return None,
    };
    let row_stride = (row_bytes + 3) & !3;

    let mut out = vec![0u8; (width as usize) * (height as usize) * 2];
    for src_y in 0..height {
        // BMP rows are bottom-up unless the height field is negative.
        let dst_y = if bottom_up { height - 1 - src_y } else { src_y };
        let row_off = pixels_off + (src_y as usize) * (row_stride as usize);
        if row_off + row_bytes as usize > raw.len() {
            return None;
        }
        let dst_row_start = (dst_y as usize) * (width as usize) * 2;
        for x in 0..width {
            let rgb565 = match bpp {
                8 => {
                    let idx = raw[row_off + x as usize] as usize;
                    *palette.get(idx).unwrap_or(&0)
                }
                4 => {
                    let b = raw[row_off + (x as usize) / 2];
                    let nib = if x & 1 == 0 { b >> 4 } else { b & 0x0F };
                    *palette.get(nib as usize).unwrap_or(&0)
                }
                1 => {
                    let b = raw[row_off + (x as usize) / 8];
                    let bit = 7 - (x & 7);
                    let v = ((b >> bit) & 1) as usize;
                    *palette.get(v).unwrap_or(&0)
                }
                // `compression` is checked to be BI_RGB above, so a
                // 16-bpp resource DIB is RGB555 by definition.
                16 => pocket_kernel::gdi::rgb555_to_rgb565(u16::from_le_bytes([
                    raw[row_off + x as usize * 2],
                    raw[row_off + x as usize * 2 + 1],
                ])),
                24 => bgrx_to_rgb565(
                    raw[row_off + x as usize * 3],
                    raw[row_off + x as usize * 3 + 1],
                    raw[row_off + x as usize * 3 + 2],
                ),
                32 => bgrx_to_rgb565(
                    raw[row_off + x as usize * 4],
                    raw[row_off + x as usize * 4 + 1],
                    raw[row_off + x as usize * 4 + 2],
                ),
                _ => 0,
            };
            let off = dst_row_start + (x as usize) * 2;
            out[off] = rgb565 as u8;
            out[off + 1] = (rgb565 >> 8) as u8;
        }
    }
    Some(DecodedDib {
        bytes: out,
        dims: (width, height),
    })
}

/// 24-bit BGR → 16-bit RGB565.
pub(super) fn bgrx_to_rgb565(b: u8, g: u8, r: u8) -> u16 {
    let r5 = (r as u16 >> 3) & 0x1F;
    let g6 = (g as u16 >> 2) & 0x3F;
    let b5 = (b as u16 >> 3) & 0x1F;
    (r5 << 11) | (g6 << 5) | b5
}

/// `int LoadStringW(HINSTANCE hInst, UINT uID, LPWSTR lpBuf, int cch)` —
/// look up the string in the PE's `RT_STRING` (type 6) resource.
/// Resource strings are bundled in blocks of 16; block id is
/// `(uID >> 4) + 1`, sub-index is `uID & 0xF`. Each block is a
/// stream of `(WORD len, wchar_t[len])` records, optionally padded.
///
/// Returns the number of wide chars copied (excluding the trailing
/// NUL); writes a NUL into `lpBuf[0]` and returns 0 if not found.
/// Shared resource-table lookup for Win32 LoadString and MFC CString IDs.
pub(crate) fn resource_string(ctx: &mut CallCtx<'_>, hinst: u32, id: u32) -> Vec<u16> {
    read_resource_string(ctx, hinst, id, false)
}

pub(crate) fn resource_string_in_module(ctx: &mut CallCtx<'_>, hinst: u32, id: u32) -> Vec<u16> {
    read_resource_string(ctx, hinst, id, true)
}

fn read_resource_string(ctx: &mut CallCtx<'_>, hinst: u32, id: u32, strict: bool) -> Vec<u16> {
    const RT_STRING: ResourceKey = ResourceKey::Id(6);
    let id = id & 0xffff;
    let block_id = (id >> 4) + 1;
    let sub = (id & 0xF) as usize;
    let mut wide: Vec<u16> = Vec::new();
    let key = ResourceKey::Id(block_id);
    let resource = if strict {
        lookup_resource_in_module(ctx.kernel, hinst, &RT_STRING, &key)
    } else {
        lookup_resource(ctx.kernel, hinst, &RT_STRING, &key)
    };
    if let Some((entry, base)) = resource {
        let va = base.wrapping_add(entry.data_rva);
        if let Ok(bytes) = ctx.cpu.read_mem(va, entry.size) {
            wide = decode_resource_string(&bytes, sub as u32);
        }
    }

    wide
}

/// Decode one slot of a standard 16-entry UTF-16 STRINGTABLE resource.
/// Module lookup and guest image access remain with the caller's resource owner.
pub(crate) fn resource_string_span(bytes: &[u8], id: u32) -> Option<std::ops::Range<usize>> {
    let mut position = 0usize;
    for slot in 0..=id & 15 {
        let raw = bytes.get(position..position.checked_add(2)?)?;
        let length = usize::from(u16::from_le_bytes(raw.try_into().ok()?));
        position += 2;
        let end = position.checked_add(length.checked_mul(2)?)?;
        bytes.get(position..end)?;
        if slot == id & 15 {
            return Some(position..end);
        }
        position = end;
    }
    None
}

/// Decode one UTF-16 string from its RT_STRING block, returning an empty vector for invalid data.
pub fn decode_resource_string(bytes: &[u8], id: u32) -> Vec<u16> {
    resource_string_span(bytes, id)
        .map(|range| {
            bytes[range]
                .chunks_exact(2)
                .map(|w| u16::from_le_bytes([w[0], w[1]]))
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn load_string_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hinst = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)? & 0xffff;
    let buffer = ctx.arg_u32(2)?;
    let capacity = ctx.arg_u32(3)? as i32;
    if capacity < 0 {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut source = 0;
    let mut units = Vec::new();
    if let Some((entry, base)) = lookup_resource(
        ctx.kernel,
        hinst,
        &ResourceKey::Id(6),
        &ResourceKey::Id((id >> 4) + 1),
    ) {
        if entry.size > 1048576 {
            set_thread_error(ctx, 13);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let Some(address) = base.checked_add(entry.data_rva) else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        if !crate::guest_memory::access(ctx, address, entry.size, Prot::READ)? {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let bytes = ctx.cpu.read_mem(address, entry.size)?;
        if let Some(range) = resource_string_span(&bytes, id) {
            source = address.checked_add(range.start as u32).unwrap_or(0);
            units.extend(
                bytes[range]
                    .chunks_exact(2)
                    .map(|w| u16::from_le_bytes([w[0], w[1]])),
            );
        }
    }
    if capacity == 0 {
        if buffer != 0 {
            if !crate::guest_memory::access(ctx, buffer, 4, Prot::WRITE)? {
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            ctx.cpu.write_mem(buffer, &source.to_le_bytes())?;
            return Ok(DispatchOutcome::ReturnedR0(units.len() as u32));
        }
        // CE's direct-pointer mode returns a borrowed, terminated string.
        // STRINGTABLE payloads are length-prefixed and need not contain NUL.
        if source == 0 || units.is_empty() {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        if units.last() == Some(&0) {
            return Ok(DispatchOutcome::ReturnedR0(source));
        }
        if let Some(&copy) = ctx.kernel.gdi.resource_strings.get(&source) {
            return Ok(DispatchOutcome::ReturnedR0(copy));
        }
        let size = (units.len() as u32 + 1) * 2;
        let total: u64 = ctx
            .kernel
            .gdi
            .resource_strings
            .values()
            .map(|p| u64::from(ctx.kernel.heap.msize(*p).unwrap_or(0)))
            .sum();
        if ctx.kernel.gdi.resource_strings.len() >= 4096 || total + u64::from(size) > 8388608 {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let DispatchOutcome::ReturnedR0(copy) = do_alloc(ctx, size)? else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        if copy == 0 {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        let bytes: Vec<_> = units
            .into_iter()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        if let Err(error) = ctx.cpu.write_mem(copy, &bytes) {
            do_free(ctx, copy);
            return Err(error.into());
        }
        ctx.kernel.gdi.resource_strings.insert(source, copy);
        return Ok(DispatchOutcome::ReturnedR0(copy));
    }
    // STRINGTABLE payloads are counted, so embedded/trailing NULs belong to
    // the resource. PEGHELP appends shortcut names at returned_length - 1;
    // dropping its counted NUL makes it overwrite the directory separator.
    let copied = units.len().min(capacity as usize - 1);
    if !crate::guest_memory::access(ctx, buffer, (copied as u32 + 1) * 2, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes: Vec<_> = units[..copied]
        .iter()
        .copied()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(buffer, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(copied as u32))
}

#[cfg(test)]
mod zero_name_tests {
    use super::*;
    #[test]
    fn zero_alias_is_scoped_and_never_masks_a_numeric_id() {
        let mut kernel = pocket_kernel::test_support::fresh_kernel();
        let ty = ResourceKey::Name("map".into());
        let entry = |name, data_rva| ResourceEntry {
            ty: ResourceKey::Name("MAP".into()),
            name,
            data_rva,
            native_leaves: Vec::new(),
            size: 10,
            codepage: 0,
        };
        kernel
            .resources
            .push(entry(ResourceKey::Name("0".into()), 100));
        kernel
            .resources
            .push(entry(ResourceKey::Name("1".into()), 110));
        assert!(lookup_resource(&kernel, 0, &ty, &ResourceKey::Id(0)).is_none());
        assert_eq!(
            find_public_resource(&kernel, 0, &ty, &ResourceKey::Id(0))
                .unwrap()
                .0
                .data_rva,
            100
        );
        assert!(find_public_resource(&kernel, 0, &ty, &ResourceKey::Id(1)).is_none());
        kernel.resources.push(entry(ResourceKey::Id(0), 120));
        assert_eq!(
            find_public_resource(&kernel, 0, &ty, &ResourceKey::Id(0))
                .unwrap()
                .0
                .data_rva,
            120
        );
    }
}

/// Both RGB files and RGBA shell resources become opaque RGB565 bitmaps.
pub(crate) fn register_rgb_bitmap(
    ctx: &mut CallCtx<'_>,
    width: u32,
    height: u32,
    pixels: impl Iterator<Item = [u8; 3]>,
) -> u32 {
    let handle = ctx.kernel.gdi.create_compatible_bitmap(width, height);
    let Some(bitmap) = ctx.kernel.gdi.bitmap_mut(handle) else {
        return 0;
    };
    for (dst, [r, g, b]) in bitmap.pixels.chunks_exact_mut(2).zip(pixels) {
        dst.copy_from_slice(&pocket_kernel::framebuffer::pack_rgb565(r, g, b).to_le_bytes());
    }
    handle
}
