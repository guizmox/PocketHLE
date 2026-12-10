//! File timestamps, class graphics attributes, and scrolling with retained pixels.
use super::*;
use crate::guest_memory::access;
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("GetFileTime", get_file_time as crate::Handler),
        ("SetFileTime", set_file_time),
        ("CompareFileTime", compare_file_time),
        ("SetClassLongW", set_class_long),
        ("GetClassLongW", get_class_long),
        ("ScrollWindowEx", scroll_window_ex),
        ("ScrollWindow", scroll_window),
        ("ScrollDC", scroll_dc),
        ("CreateRectRgn", create_region),
        ("CreateRectRgnIndirect", create_region_indirect),
        ("SetRectRgn", set_region),
        ("CombineRgn", combine_region),
        ("OffsetRgn", offset_region),
        ("GetCharWidth32", char_widths),
        ("GetCharWidth32W", char_widths),
        ("GetCharABCWidths", char_abc_widths),
        ("GetCharABCWidthsW", char_abc_widths),
        ("GetObjectType", object_type),
        ("GetCurrentPositionEx", current_position),
        ("ExtCreateRegion", ext_create_region),
        ("GetRgnBox", get_region_box),
        ("GetRegionData", get_region_data),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    ret(0)
}
pub(super) fn get_file_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let Some(times) = ctx.kernel.vfs.file_times(handle) else {
        return fail(ctx, 6);
    };
    let pointers = [ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?];
    for p in pointers {
        if p != 0 {
            if !access(ctx, p, 8, Prot::WRITE)? {
                return fail(ctx, 87);
            }
        }
    }
    for (p, value) in pointers.into_iter().zip(times) {
        if p != 0 {
            ctx.cpu.write_mem(p, &value.to_le_bytes())?;
        }
    }
    ret(1)
}
pub(super) fn compare_file_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    let a = u64::from_le_bytes(ctx.cpu.read_mem(a, 8)?.try_into().unwrap());
    let b = u64::from_le_bytes(ctx.cpu.read_mem(b, 8)?.try_into().unwrap());
    ret(match a.cmp(&b) {
        std::cmp::Ordering::Less => u32::MAX,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}
fn class_name(ctx: &CallCtx<'_>, hwnd: u32) -> Option<String> {
    ctx.kernel
        .window_classes
        .get(&hwnd)
        .map(|n| n.to_lowercase())
}
pub(super) fn get_class_long(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)? as i32;
    let Some(name) = class_name(ctx, hwnd) else {
        return fail(ctx, 1400);
    };
    ret(ctx
        .kernel
        .gdi
        .class_values
        .get(&(name.clone(), index))
        .copied()
        .unwrap_or_else(|| {
            if index == -24 {
                ctx.kernel
                    .window_class_procs
                    .iter()
                    .find_map(|(n, p)| n.eq_ignore_ascii_case(&name).then_some(*p))
                    .unwrap_or(0)
            } else {
                0
            }
        }))
}
pub(super) fn set_class_long(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)? as i32;
    let value = ctx.arg_u32(2)?;
    let Some(name) = class_name(ctx, hwnd) else {
        return fail(ctx, 1400);
    };
    if !matches!(index, -26 | -24 | -20 | -18 | -16 | -14 | -12 | -10 | -8) {
        return fail(ctx, 1413);
    }
    let old = ctx
        .kernel
        .gdi
        .class_values
        .insert((name.clone(), index), value)
        .unwrap_or_else(|| {
            if index == -24 {
                ctx.kernel
                    .window_class_procs
                    .iter()
                    .find_map(|(n, p)| n.eq_ignore_ascii_case(&name).then_some(*p))
                    .unwrap_or(0)
            } else {
                0
            }
        });
    if index == -24 {
        let key = ctx
            .kernel
            .window_class_procs
            .keys()
            .find(|n| n.eq_ignore_ascii_case(&name))
            .cloned()
            .unwrap_or(name.clone());
        ctx.kernel.window_class_procs.insert(key, value);
        let windows: Vec<_> = ctx
            .kernel
            .window_classes
            .iter()
            .filter(|(_, n)| n.eq_ignore_ascii_case(&name))
            .map(|(h, _)| *h)
            .collect();
        for h in windows {
            if ctx.kernel.window_procs.get(&h) == Some(&old) {
                ctx.kernel.window_procs.insert(h, value);
            }
        }
    }
    ret(old)
}
fn read_rect_or(ctx: &mut CallCtx<'_>, p: u32, default: [i32; 4]) -> Result<[i32; 4], KernelError> {
    if p == 0 {
        return Ok(default);
    }
    let b = ctx.cpu.read_mem(p, 16)?;
    Ok(std::array::from_fn(|i| {
        i32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}
fn write_rect_value(ctx: &mut CallCtx<'_>, p: u32, r: [i32; 4]) -> Result<(), KernelError> {
    if p != 0 {
        ctx.cpu.write_mem(
            p,
            &r.into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>(),
        )?;
    }
    Ok(())
}
pub(super) fn intersection(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    let r = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    if r[0] >= r[2] || r[1] >= r[3] {
        [0; 4]
    } else {
        r
    }
}
pub(super) fn subtract(a: [i32; 4], b: [i32; 4]) -> Vec<[i32; 4]> {
    if a[0] >= a[2] || a[1] >= a[3] {
        return vec![];
    }
    let b = intersection(a, b);
    if b == [0; 4] {
        return vec![a];
    }
    [
        [a[0], a[1], a[2], b[1]],
        [a[0], b[3], a[2], a[3]],
        [a[0], b[1], b[0], b[3]],
        [b[2], b[1], a[2], b[3]],
    ]
    .into_iter()
    .filter(|r| r[0] < r[2] && r[1] < r[3])
    .collect()
}
pub(super) fn bounds(rects: &[[i32; 4]]) -> [i32; 4] {
    rects
        .iter()
        .copied()
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
        .unwrap_or([0; 4])
}
fn complexity(rects: &[[i32; 4]]) -> u32 {
    if rects.is_empty() {
        1
    } else if rects.len() == 1 {
        2
    } else {
        3
    }
}
pub(super) fn create_region_indirect(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return fail(ctx, 87);
    }
    let Ok(bytes) = ctx.cpu.read_mem(pointer, 16) else {
        return fail(ctx, 87);
    };
    let rect =
        std::array::from_fn(|i| i32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()));
    create_rect_region(ctx, rect)
}
fn create_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let r = [
        ctx.arg_u32(0)? as i32,
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
    ];
    create_rect_region(ctx, r)
}
fn create_rect_region(ctx: &mut CallCtx<'_>, r: [i32; 4]) -> Result<DispatchOutcome, KernelError> {
    let rects = if r[0] < r[2] && r[1] < r[3] {
        vec![r]
    } else {
        vec![]
    };
    ret(ctx.kernel.gdi.create_region(rects))
}
fn object_type(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    // USER window DCs use private bitmaps internally, but remain display DCs
    // in the guest ABI. Only application-created memory DCs report OBJ_MEMDC.
    if ctx.kernel.owned_window_dcs().any(|dc| dc == h) {
        return ret(3);
    }
    match ctx.kernel.gdi.object_type(h) {
        Some(kind) => ret(kind),
        None => fail(ctx, 6),
    }
}

fn current_position(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(dc) = ctx.kernel.gdi.dc(h) else {
        return fail(ctx, 6);
    };
    let point = dc.current_position;
    if !access(ctx, out, 8, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(
        out,
        &[point.0, point.1]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    ret(1)
}
fn ext_create_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let transform = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let data = ctx.arg_u32(2)?;
    if size < 32 || !access(ctx, data, 32, Prot::READ)? {
        return fail(ctx, 87);
    }
    let header = ctx.cpu.read_mem(data, 32)?;
    let fields: [u32; 4] =
        std::array::from_fn(|i| u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap()));
    let [header_size, kind, count, bytes] = fields;
    if header_size != 32
        || kind != 1
        || count > 4096
        || bytes != 0 && bytes < count * 16
        || size < 32 + count * 16
        || !access(ctx, data, 32 + count * 16, Prot::READ)?
    {
        return fail(ctx, 87);
    }
    let mut matrix = [1i32, 0, 0, 1, 0, 0];
    if transform != 0 {
        if !access(ctx, transform, 24, Prot::READ)? {
            return fail(ctx, 87);
        }
        let raw = ctx.cpu.read_mem(transform, 24)?;
        for (i, w) in raw.chunks_exact(4).enumerate() {
            let f = f32::from_le_bytes(w.try_into().unwrap());
            // Rectangular regions represent exact integral axis transforms;
            // shear/rotation and fractional coverage need a polygon region.
            if !f.is_finite()
                || f.fract() != 0.0
                || f64::from(f) < i32::MIN as f64
                || f64::from(f) > i32::MAX as f64
            {
                return fail(ctx, 50);
            }
            matrix[i] = f as i32;
        }
        if matrix[1] != 0 || matrix[2] != 0 {
            return fail(ctx, 50);
        }
    }
    let raw = ctx.cpu.read_mem(data + 32, count * 16)?;
    let mut rects = Vec::new();
    for r in raw.chunks_exact(16) {
        let p: [i32; 4] =
            std::array::from_fn(|i| i32::from_le_bytes(r[i * 4..i * 4 + 4].try_into().unwrap()));
        if p[0] >= p[2] || p[1] >= p[3] {
            continue;
        }
        let next: Option<Vec<_>> = p
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                v.checked_mul(matrix[if i % 2 == 0 { 0 } else { 3 }])?
                    .checked_add(matrix[if i % 2 == 0 { 4 } else { 5 }])
            })
            .collect();
        let Some(p) = next else {
            return fail(ctx, 87);
        };
        let r = [
            p[0].min(p[2]),
            p[1].min(p[3]),
            p[0].max(p[2]),
            p[1].max(p[3]),
        ];
        if r[0] < r[2] && r[1] < r[3] {
            rects.push(r);
        }
    }
    ret(ctx.kernel.gdi.create_region(rects))
}

fn char_widths(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let first = ctx.arg_u32(1)?;
    let last = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    let Some(dc) = ctx.kernel.gdi.dc(dc) else {
        return fail(ctx, 6);
    };
    let font = pocket_kernel::text::selected(&ctx.kernel.gdi, dc.selected_font);
    if first > last || last > u16::MAX as u32 {
        return fail(ctx, 87);
    }
    let bytes = (last - first + 1) * 4;
    if !access(ctx, out, bytes, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    let widths: Vec<_> = (first..=last)
        .flat_map(|c| {
            pocket_kernel::text::layout(font.as_ref(), &[c as u16])
                .width
                .to_le_bytes()
        })
        .collect();
    ctx.cpu.write_mem(out, &widths)?;
    ret(1)
}

fn char_abc_widths(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (hdc, first, last, out) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    let Some(dc) = ctx.kernel.gdi.dc(hdc) else {
        return fail(ctx, 6);
    };
    if first > last || last > u32::from(u16::MAX) {
        return fail(ctx, 87);
    }
    let Some(font) = pocket_kernel::text::selected(&ctx.kernel.gdi, dc.selected_font) else {
        return fail(ctx, 87);
    };
    let length = (last - first + 1) * 12;
    if !access(ctx, out, length, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    let data: Vec<_> = pocket_kernel::text::abc_widths(&font, first as u16..=last as u16)
        .flatten()
        .flat_map(i32::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(out, &data)?;
    ret(1)
}

#[cfg(test)]
mod text_tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn abc_widths_preserve_space_advance_and_report_the_selected_outline() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let dc = kernel.gdi.create_memory_dc();
        let font = kernel.gdi.create_font(-20);
        kernel.gdi.select_into(dc, font);
        for ch in [' ', 'W'] {
            let args = [dc, ch as u32, ch as u32, 0x1000];
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "GetCharABCWidths",
                    &args
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            let data = cpu.read_mem(0x1000, 12).unwrap();
            let abc: [i32; 3] = std::array::from_fn(|i| {
                i32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())
            });
            let selected = pocket_kernel::text::selected(&kernel.gdi, font).unwrap();
            let width = pocket_kernel::text::layout(Some(&selected), &[ch as u16]).width;
            assert_eq!(abc.into_iter().sum::<i32>(), width);
            assert_eq!(abc[1] > 0, ch != ' ');
        }
    }
}

fn offset_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let (dx, dy) = (ctx.arg_u32(1)? as i32, ctx.arg_u32(2)? as i32);
    let Some(region) = ctx.kernel.gdi.regions.get(&h) else {
        return fail(ctx, 6);
    };
    let moved: Option<Vec<[i32; 4]>> = region
        .iter()
        .map(|r| {
            Some([
                r[0].checked_add(dx)?,
                r[1].checked_add(dy)?,
                r[2].checked_add(dx)?,
                r[3].checked_add(dy)?,
            ])
        })
        .collect();
    let Some(moved) = moved else {
        return fail(ctx, 87);
    };
    let kind = complexity(&moved);
    ctx.kernel.gdi.regions.insert(h, moved);
    ret(kind)
}
fn region_difference(a: &[[i32; 4]], b: &[[i32; 4]], budget: &mut usize) -> Option<Vec<[i32; 4]>> {
    let mut result = a.to_vec();
    for &cut in b {
        let mut next = Vec::new();
        for r in result {
            *budget = budget.checked_sub(1)?;
            next.extend(subtract(r, cut));
            if next.len() > 4096 {
                return None;
            }
        }
        result = next;
    }
    Some(result)
}
fn region_boolean(a: &[[i32; 4]], b: &[[i32; 4]], mode: u32) -> Option<Vec<[i32; 4]>> {
    let mut budget = 1_000_000usize;
    let mut result = match mode {
        1 => {
            let mut out = Vec::new();
            for &a in a {
                for &b in b {
                    budget = budget.checked_sub(1)?;
                    let r = intersection(a, b);
                    if r != [0; 4] {
                        out.push(r);
                        if out.len() > 4096 {
                            return None;
                        }
                    }
                }
            }
            out
        }
        2 => {
            let mut out = a.to_vec();
            out.extend(region_difference(b, a, &mut budget)?);
            out
        }
        3 => {
            let mut out = region_difference(a, b, &mut budget)?;
            out.extend(region_difference(b, a, &mut budget)?);
            out
        }
        4 => region_difference(a, b, &mut budget)?,
        5 => a.to_vec(),
        _ => return None,
    };
    if result.len() > 4096 {
        return None;
    }
    // Coalesce adjacent bands; pixels and holes remain exact. The same shared
    // rectangle representation is already saved with GDI's regions and clips.
    let mut changed = true;
    while changed {
        changed = false;
        'pairs: for i in 0..result.len() {
            for j in i + 1..result.len() {
                budget = budget.checked_sub(1)?;
                let (a, b) = (result[i], result[j]);
                if a[0] == b[0] && a[2] == b[2] && (a[3] == b[1] || b[3] == a[1])
                    || a[1] == b[1] && a[3] == b[3] && (a[2] == b[0] || b[2] == a[0])
                {
                    result[i] = [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ];
                    result.swap_remove(j);
                    changed = true;
                    break 'pairs;
                }
            }
        }
    }
    result.sort_unstable_by_key(|r| (r[1], r[0], r[3], r[2]));
    Some(result)
}
fn combine_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (dest, a, b, mode) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    if !(1..=5).contains(&mode) {
        return fail(ctx, 87);
    }
    let (Some(a), true) = (
        ctx.kernel.gdi.regions.get(&a),
        ctx.kernel.gdi.regions.contains_key(&dest),
    ) else {
        return fail(ctx, 6);
    };
    let b = if mode == 5 {
        &[][..]
    } else {
        let Some(b) = ctx.kernel.gdi.regions.get(&b) else {
            return fail(ctx, 6);
        };
        b.as_slice()
    };
    let Some(result) = region_boolean(a, b, mode) else {
        return fail(ctx, 8);
    };
    let kind = complexity(&result);
    ctx.kernel.gdi.regions.insert(dest, result);
    ret(kind)
}

fn set_region(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let r = [
        ctx.arg_u32(1)? as i32,
        ctx.arg_u32(2)? as i32,
        ctx.arg_u32(3)? as i32,
        ctx.arg_u32(4)? as i32,
    ];
    let Some(region) = ctx.kernel.gdi.regions.get_mut(&handle) else {
        return fail(ctx, 6);
    };
    *region = if r[0] < r[2] && r[1] < r[3] {
        vec![r]
    } else {
        vec![]
    };
    ret(1)
}
pub(super) fn get_region_box(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let Some(region) = ctx.kernel.gdi.regions.get(&handle) else {
        return fail(ctx, 6);
    };
    let r = bounds(region);
    let kind = complexity(region);
    write_rect_value(ctx, out, r)?;
    ret(kind)
}
pub(super) fn get_region_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const HEADER_BYTES: u32 = 32;
    const RECT_BYTES: u32 = 16;
    let region = ctx.arg_u32(0)?;
    let capacity = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    let Some(rects) = ctx.kernel.gdi.regions.get(&region) else {
        return fail(ctx, ERROR_INVALID_HANDLE);
    };
    let count = rects.len() as u32;
    let payload_bytes = count * RECT_BYTES;
    let size = HEADER_BYTES + payload_bytes;
    if out == 0 {
        return ret(size);
    }
    if capacity < size {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    for field in [HEADER_BYTES, 1, count, payload_bytes] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    for rect in std::iter::once(bounds(rects)).chain(rects.iter().copied()) {
        for coordinate in rect {
            bytes.extend_from_slice(&coordinate.to_le_bytes());
        }
    }
    if !vfs_probe_output(ctx, out, size) {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    ctx.cpu.write_mem(out, &bytes)?;
    ret(size)
}

fn scroll_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    let source = ctx.arg_u32(3)?;
    let clip = ctx.arg_u32(4)?;
    let result = scroll(ctx, hwnd, dx, dy, source, clip, 0, 0, 6)?;
    ret(u32::from(result != 0))
}
pub(super) fn scroll_window_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    let source = ctx.arg_u32(3)?;
    let clip = ctx.arg_u32(4)?;
    let region = ctx.arg_u32(5)?;
    let out = ctx.arg_u32(6)?;
    let flags = ctx.arg_u32(7)?;
    ret(scroll(ctx, hwnd, dx, dy, source, clip, region, out, flags)?)
}
fn scroll_dc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dc = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    let source = ctx.arg_u32(3)?;
    let clip = ctx.arg_u32(4)?;
    let region = ctx.arg_u32(5)?;
    let out = ctx.arg_u32(6)?;
    let Some(_) = scroll_dc_pixels(ctx, dc, dx, dy, source, clip, region, out)? else {
        return ret(0);
    };
    sync_dst_dib_to_guest(ctx, dc)?;
    ret(1)
}

#[allow(clippy::too_many_arguments)]
fn scroll(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    dx: i32,
    dy: i32,
    source: u32,
    clip: u32,
    region: u32,
    out: u32,
    flags: u32,
) -> Result<u32, KernelError> {
    if hwnd == 0
        || !(hwnd == FAKE_HWND
            || ctx.kernel.window_classes.contains_key(&hwnd)
            || ctx.kernel.controls.get(hwnd).is_some())
    {
        set_thread_error(ctx, 1400);
        return Ok(0);
    }
    let dc = window_dc(ctx, hwnd);
    let Some((source, exposed)) = scroll_dc_pixels(ctx, dc, dx, dy, source, clip, region, out)?
    else {
        return Ok(0);
    };
    if flags & 1 != 0 {
        let mut children: Vec<_> = ctx
            .kernel
            .window_parents
            .iter()
            .filter(|(_, p)| **p == hwnd)
            .map(|(h, _)| *h)
            .collect();
        children.extend(ctx.kernel.controls.children_of(hwnd));
        children.sort();
        children.dedup();
        for child in children {
            let r = ctx
                .kernel
                .controls
                .get(child)
                .map(|c| (c.x, c.y, c.w, c.h))
                .or_else(|| ctx.kernel.window_rects.get(&child).copied());
            let Some((x, y, cw, ch)) = r else {
                continue;
            };
            if intersection([x, y, x.saturating_add(cw), y.saturating_add(ch)], source) == [0; 4] {
                continue;
            }
            let (nx, ny) = (x.saturating_add(dx), y.saturating_add(dy));
            if let Some(r) = ctx.kernel.window_rects.get_mut(&child) {
                r.0 = nx;
                r.1 = ny;
            }
            if let Some(c) = ctx.kernel.controls.get_mut(child) {
                c.x = nx;
                c.y = ny;
            }
            if let Some(p) = ctx.kernel.controls.panel_mut(child) {
                p.x = nx;
                p.y = ny;
            }
            if ctx.kernel.posted_messages.len() < 256 {
                ctx.kernel.posted_messages.push_back((
                    child,
                    3,
                    0,
                    (nx as u32 & 0xffff) | ((ny as u32 & 0xffff) << 16),
                ));
            }
            if (nx, ny) != (x, y) {
                ctx.kernel.framebuffer.mark_dirty();
            }
        }
    }
    if !exposed.is_empty() && flags & 6 != 0 {
        if flags & 6 == 6 {
            ctx.kernel
                .gdi
                .scroll_erases
                .entry(hwnd)
                .or_default()
                .extend(exposed.iter().copied());
            if ctx.kernel.posted_messages.len() < 256 {
                ctx.kernel
                    .posted_messages
                    .push_back((hwnd, WM_ERASEBKGND, dc, 0));
            }
        }
        queue_window_paint(ctx.kernel, hwnd);
    }
    sync_dst_dib_to_guest(ctx, dc)?;
    Ok(complexity(&exposed))
}
#[allow(clippy::too_many_arguments)]
fn scroll_dc_pixels(
    ctx: &mut CallCtx<'_>,
    dc: u32,
    dx: i32,
    dy: i32,
    source: u32,
    clip: u32,
    region: u32,
    out: u32,
) -> Result<Option<([i32; 4], Vec<[i32; 4]>)>, KernelError> {
    if region != 0 && !ctx.kernel.gdi.regions.contains_key(&region) {
        set_thread_error(ctx, 6);
        return Ok(None);
    }
    if out != 0 && !vfs_probe_output(ctx, out, 16) {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(None);
    }
    sync_dib_from_guest(ctx, dc)?;
    let Some(surface) = surface_for_dc(ctx.kernel, dc) else {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(None);
    };
    let (w, h) = surface.dimensions();
    drop(surface);
    let client = [0, 0, w as i32, h as i32];
    let source = intersection(read_rect_or(ctx, source, client)?, client);
    let clip = intersection(read_rect_or(ctx, clip, client)?, client);
    let shifted = [
        source[0].saturating_add(dx),
        source[1].saturating_add(dy),
        source[2].saturating_add(dx),
        source[3].saturating_add(dy),
    ];
    let dest = intersection(shifted, clip);
    let exposed = subtract(intersection(source, clip), dest);
    if (dx != 0 || dy != 0) && dest != [0; 4] {
        let mut surf = surface_for_dc(ctx.kernel, dc).unwrap();
        let before = surf.pixels().to_vec();
        let mut changed = false;
        for y in dest[1]..dest[3] {
            for x in dest[0]..dest[2] {
                let sx = i64::from(x) - i64::from(dx);
                let sy = i64::from(y) - i64::from(dy);
                if sx < i64::from(source[0])
                    || sx >= i64::from(source[2])
                    || sy < i64::from(source[1])
                    || sy >= i64::from(source[3])
                {
                    continue;
                }
                let from = (sy as usize * w as usize + sx as usize) * 2;
                let to = (y as usize * w as usize + x as usize) * 2;
                if surf.pixels()[to..to + 2] != before[from..from + 2] {
                    changed = true;
                    surf.pixels_mut()[to..to + 2].copy_from_slice(&before[from..from + 2]);
                }
            }
        }
        if changed {
            surf.mark_dirty();
        }
    }
    if region != 0 {
        *ctx.kernel.gdi.regions.get_mut(&region).unwrap() = exposed.clone();
    }
    write_rect_value(ctx, out, bounds(&exposed))?;
    Ok(Some((source, exposed)))
}

/// Apply deferred class-brush erasure only to newly exposed pixels.
pub(super) fn erase_scroll_region(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    dc: u32,
) -> Result<bool, KernelError> {
    let Some(rects) = ctx.kernel.gdi.scroll_erases.remove(&hwnd) else {
        return Ok(false);
    };
    let brush =
        class_name(ctx, hwnd).and_then(|n| ctx.kernel.gdi.class_values.get(&(n, -10)).copied());
    let color = brush
        .and_then(|b| class_background_color(ctx, b))
        .or(ctx.kernel.window_background);
    if let Some(color) = color {
        if let Some(mut surf) = surface_for_dc(ctx.kernel, dc) {
            for r in rects {
                surf.fill_rect(
                    r[0],
                    r[1],
                    r[2] - r[0],
                    r[3] - r[1],
                    colorref_to_rgb565(color),
                );
            }
            surf.mark_dirty();
        }
        sync_dst_dib_to_guest(ctx, dc)?;
    }
    Ok(true)
}

fn set_file_time(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let mut times = [None; 3];
    for (i, t) in times.iter_mut().enumerate() {
        let p = ctx.arg_u32((i + 1) as u8)?;
        if p != 0 {
            if !access(ctx, p, 8, Prot::READ)? {
                set_thread_error(ctx, 87);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            *t = Some(u64::from_le_bytes(
                ctx.cpu.read_mem(p, 8)?.try_into().expect("FILETIME size"),
            ));
        }
    }

    match ctx.kernel.vfs.set_file_times(h, times) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(e) => {
            set_thread_error(ctx, e);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}
