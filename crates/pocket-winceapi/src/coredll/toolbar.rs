//! Stateful 32-bit WinCE toolbar messages for native subclasses.
use super::*;
use pocket_kernel::gdi::Bitmap;
/// Standard toolbar strips are supplied by the HLE control, including when
/// portable Explorer is launched without any system DLL resources.
pub(super) fn standard_bitmap(ctx: &mut CallCtx<'_>, id: u32) -> Option<(u32, u32, i32)> {
    let (view, size, count) = match id {
        0 => (false, 16, 15),
        1 => (false, 24, 15),
        4 => (true, 16, 12),
        5 => (true, 24, 12),
        _ => return None,
    };
    let face = colorref_to_rgb565(ctx.kernel.gdi.system_color(15));
    let mut strip = Bitmap::new(size * count, size);
    for i in 0..count {
        let mut icon = Bitmap::new(16, 16);
        let mut s = Surface::Bitmap(&mut icon);
        s.fill_rect(0, 0, 16, 16, face);
        standard_icon(&mut s, view, i);
        for y in 0..size {
            for x in 0..size {
                let src = ((y * 16 / size) * 16 + x * 16 / size) as usize * 2;
                let dst = (y * size * count + i * size + x) as usize * 2;
                strip.pixels[dst..dst + 2].copy_from_slice(&icon.pixels[src..src + 2]);
            }
        }
    }
    Some((ctx.kernel.gdi.register_dib(strip), count, size as i32))
}

fn standard_icon(s: &mut Surface<'_>, view: bool, index: u32) {
    let blue = 0x001f;
    let navy = 0x0010;
    let white = 0xffff;
    let yellow = 0xff08;
    let black = 0;
    let grey = 0x8410;
    let red = 0xf800;
    let line = |s: &mut Surface<'_>, x0: i32, y0: i32, x1: i32, y1: i32, color| {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for n in 0..=steps {
            s.put_pixel(
                x0 + (x1 - x0) * n / steps,
                y0 + (y1 - y0) * n / steps,
                color,
            );
        }
    };
    let paper = |s: &mut Surface<'_>, x, y, w, h| {
        s.fill_rect(x, y, w, h, navy);
        s.fill_rect(x + 1, y + 1, w - 2, h - 2, white);
        for yy in (y + 3..y + h - 2).step_by(3) {
            s.fill_rect(x + 2, yy, w - 4, 1, grey);
        }
    };
    let folder = |s: &mut Surface<'_>| {
        s.fill_rect(1, 5, 14, 9, navy);
        s.fill_rect(2, 3, 6, 3, navy);
        s.fill_rect(3, 4, 4, 2, yellow);
        s.fill_rect(2, 6, 12, 7, yellow);
        s.fill_rect(2, 6, 12, 1, white);
    };
    let cross = |s: &mut Surface<'_>| {
        line(s, 4, 4, 12, 12, red);
        line(s, 5, 4, 13, 12, red);
        line(s, 12, 4, 4, 12, red);
        line(s, 13, 4, 5, 12, red);
    };
    if view {
        match index {
            0 | 1 => {
                let (step, size) = if index == 0 { (7, 5) } else { (5, 3) };
                for y in (2..14).step_by(step) {
                    for x in (2..14).step_by(step) {
                        s.fill_rect(x, y, size, size, navy);
                        s.fill_rect(x + 1, y + 1, size - 1, size - 1, yellow);
                    }
                }
            }
            2..=7 => {
                for y in [3, 7, 11] {
                    s.fill_rect(2, y, 2, 2, blue);
                    s.fill_rect(6, y, 7, 1, black);
                }
                if index == 3 {
                    for x in [8, 12] {
                        s.fill_rect(x, 2, 1, 12, grey);
                    }
                }
                if index >= 4 {
                    for n in 0..3 {
                        s.fill_rect(12 - n, 2 + n, 1 + 2 * n, 1, blue);
                    }
                }
            }
            8 | 11 => {
                folder(s);
                if index == 8 {
                    s.fill_rect(7, 6, 2, 6, blue);
                    for n in 0..4 {
                        s.fill_rect(7 - n, 4 + n, 2 + 2 * n, 1, blue);
                    }
                } else {
                    s.fill_rect(11, 1, 1, 5, red);
                    s.fill_rect(9, 3, 5, 1, red);
                }
            }
            9 | 10 => {
                for (x, y) in [(1, 2), (8, 8)] {
                    s.fill_rect(x, y, 7, 5, navy);
                    s.fill_rect(x + 1, y + 1, 5, 3, blue);
                    s.fill_rect(x + 3, y + 5, 1, 1, black);
                }
                line(s, 4, 8, 11, 5, black);
                if index == 10 {
                    cross(s);
                }
            }
            _ => {}
        }
        return;
    }
    match index {
        0 => {
            for x in [2, 9] {
                s.fill_rect(x, 10, 5, 4, navy);
                s.fill_rect(x + 1, 11, 3, 2, white);
            }
            line(s, 4, 11, 12, 2, grey);
            line(s, 11, 11, 3, 2, grey);
        }
        1 => {
            paper(s, 2, 2, 8, 10);
            paper(s, 6, 5, 8, 10);
        }
        2 => {
            s.fill_rect(3, 2, 10, 12, navy);
            s.fill_rect(4, 3, 8, 10, yellow);
            paper(s, 6, 5, 8, 10);
            s.fill_rect(6, 1, 4, 3, grey);
        }
        3 | 4 => {
            let mirror = |x| if index == 3 { x } else { 15 - x };
            for (a, b) in [((3, 6), (9, 4)), ((9, 4), (13, 7)), ((13, 7), (13, 11))] {
                line(s, mirror(a.0), a.1, mirror(b.0), b.1, blue);
            }
            for n in 0..4 {
                s.fill_rect(mirror(3 + n), 3 + n, 1, 1 + 2 * (3 - n), blue);
            }
        }
        5 => cross(s),
        6 | 10 => {
            paper(s, 4, 1, 9, 14);
            if index == 6 {
                s.fill_rect(1, 3, 5, 1, red);
                s.fill_rect(3, 1, 1, 5, red);
            }
        }
        7 => folder(s),
        8 => {
            s.fill_rect(2, 2, 12, 12, navy);
            s.fill_rect(3, 3, 10, 10, blue);
            s.fill_rect(5, 3, 6, 4, white);
            s.fill_rect(5, 9, 6, 4, white);
            s.fill_rect(9, 3, 1, 3, black);
        }
        9 => {
            paper(s, 2, 1, 9, 13);
            s.fill_rect(7, 7, 6, 6, navy);
            s.fill_rect(8, 8, 4, 4, white);
            line(s, 12, 12, 15, 15, navy);
        }
        11 => {
            s.fill_rect(3, 1, 10, 14, blue);
            s.fill_rect(6, 3, 5, 1, white);
            s.fill_rect(10, 4, 1, 3, white);
            s.fill_rect(8, 7, 3, 1, white);
            s.fill_rect(7, 8, 1, 2, white);
            s.fill_rect(7, 12, 1, 1, white);
        }
        12 => {
            for x in [1, 9] {
                s.fill_rect(x, 6, 6, 8, black);
                s.fill_rect(x + 1, 7, 4, 3, navy);
                s.fill_rect(x + 1, 3, 4, 3, grey);
            }
            s.fill_rect(6, 7, 4, 2, black);
        }
        13 => {
            paper(s, 1, 2, 6, 10);
            paper(s, 10, 5, 5, 10);
            s.fill_rect(6, 7, 5, 2, blue);
            line(s, 9, 5, 12, 8, blue);
            line(s, 9, 11, 12, 8, blue);
        }
        14 => {
            paper(s, 4, 1, 8, 9);
            s.fill_rect(1, 6, 14, 7, black);
            s.fill_rect(2, 7, 12, 5, grey);
            s.fill_rect(4, 10, 8, 5, white);
            s.put_pixel(12, 8, blue);
        }
        _ => {}
    }
}
fn shell_projection(kernel: &KernelState, hwnd: u32) -> bool {
    kernel
        .gdi
        .shell_menus
        .bars
        .get(&hwnd)
        .is_some_and(|b| b.bounds.is_none() || b.menu != 0)
}
fn autosize(ctx: &mut CallCtx<'_>, hwnd: u32) -> Result<(), KernelError> {
    let Some(c) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::Toolbar)
    else {
        return Ok(());
    };
    let (parent, height, width) = (c.parent, c.toolbar.button_size.1.max(1) + 2, c.w);
    if ctx
        .kernel
        .controls
        .get(parent)
        .is_some_and(|c| c.class == ControlClass::Rebar)
    {
        command_bar::layout(ctx, parent)?;
    } else {
        let width = ctx.kernel.window_client_size(parent).map_or(width, |s| s.0);
        let c = ctx.kernel.controls.get_mut(hwnd).unwrap();
        c.w = width;
        c.h = height;
        queue_window_paint(ctx.kernel, parent);
    }
    queue_window_paint(ctx.kernel, hwnd);
    Ok(())
}
pub(crate) fn message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    let shell_menu = ctx
        .kernel
        .gdi
        .shell_menus
        .bars
        .get(&hwnd)
        .filter(|_| shell_projection(ctx.kernel, hwnd))
        .map(|b| b.menu);
    if let Some(menu) = shell_menu {
        if let Some(result) = shell_message(ctx, hwnd, menu, msg, wp, lp)? {
            return Ok(Some(result));
        }
    }
    if shell_menu.is_none()
        && !ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::Toolbar)
        || !(0x400..=0x460).contains(&msg)
    {
        return Ok(None);
    }
    if msg == 0x451 {
        return set_help(ctx, hwnd, shell_menu.is_some(), wp, lp);
    }
    if msg == 0x421 {
        autosize(ctx, hwnd)?;
        return Ok(Some(0));
    }
    if msg == 0x425 {
        // TB_SETPARENT changes notifications, not the window hierarchy.
        let parent = ctx
            .kernel
            .controls
            .get(hwnd)
            .map(|c| c.parent)
            .or_else(|| ctx.kernel.gdi.shell_menus.bars.get(&hwnd).map(|b| b.owner))
            .unwrap_or(0);
        return Ok(Some(
            ctx.kernel
                .window_extra
                .insert((hwnd, -1201), wp)
                .unwrap_or(parent),
        ));
    }
    if msg == 0x413 {
        if wp == 0 || wp > 4096 {
            return Ok(Some(u32::MAX));
        }
        let Ok(b) = ctx.cpu.read_mem(lp, 8) else {
            return Ok(Some(u32::MAX));
        };
        let module = u32::from_le_bytes(b[..4].try_into().unwrap());
        let resource = u32::from_le_bytes(b[4..].try_into().unwrap());
        return Ok(Some(add_bitmap(ctx, hwnd, module, resource, wp)?));
    }
    let Some(ButtonBatch {
        records,
        labels,
        strings,
    }) = read_buttons(ctx, hwnd, shell_menu, msg, wp, lp)?
    else {
        return Ok(Some(0));
    };
    let mut bar = state(ctx.kernel, hwnd).unwrap();
    let before = (
        bar.buttons.clone(),
        bar.button_size,
        bar.bitmap_size,
        bar.bitmaps.clone(),
    );
    let id = bar.buttons.iter().position(|b| b[1] == wp);
    let mut text_changed = false;
    let out = match msg {
        0x41e => u32::from(wp == 20),
        0x414 | 0x444 | 0x415 | 0x443 | 0x416 => {
            let Some(edit) = ButtonEdit::plan(msg, wp, bar.buttons.len(), records, labels) else {
                return Ok(Some(0));
            };
            let items = shell_menu.map(|menu| ctx.kernel.menu_items.entry(menu).or_default());
            u32::from(edit.apply(&mut bar, items))
        }
        0x417 => {
            if let Some(b) = bar.buttons.get(wp as usize) {
                u32::from(
                    ctx.cpu
                        .write_mem(
                            lp,
                            &b.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(),
                        )
                        .is_ok(),
                )
            } else {
                0
            }
        }
        0x418 => bar.buttons.len() as u32,
        0x419 => id.map_or(u32::MAX, |i| i as u32),
        0x412 => id.map_or(u32::MAX, |i| bar.buttons[i][2] & 255),
        0x411 => {
            if let Some(i) = id {
                bar.buttons[i][2] = (bar.buttons[i][2] & !255) | (lp & 255);
                1
            } else {
                0
            }
        }
        0x401..=0x405 => {
            let mask = button_mask(msg);
            if let Some(i) = id {
                if msg == 0x402 {
                    bar.set_checked(i, lp & 65535 != 0);
                } else {
                    bar.buttons[i][2] =
                        (bar.buttons[i][2] & !mask) | if lp & 65535 != 0 { mask } else { 0 };
                }
                1
            } else {
                0
            }
        }
        0x409..=0x40d => {
            let mask = button_mask(msg);
            id.map_or(0, |i| u32::from(bar.buttons[i][2] & mask != 0))
        }
        0x41f | 0x420 => {
            let size = ((lp & 65535) as i32, (lp >> 16) as i32);
            if size.0 == 0 || size.1 == 0 || size.0 > 4096 || size.1 > 4096 {
                0
            } else {
                if msg == 0x41f {
                    bar.button_size = size;
                } else {
                    bar.bitmap_size = size;
                }
                1
            }
        }
        0x440 => {
            let Some(i) = id else {
                return Ok(Some(0));
            };
            let Some(changed) = update_button(ctx, &mut bar, i, shell_menu, lp)? else {
                return Ok(Some(0));
            };
            text_changed = changed;
            1
        }
        0x43a => (bar.button_size.0 as u32) | ((bar.button_size.1 as u32) << 16),
        0x41d => {
            if let Some((_, rect)) = bar.button_rects().find(|(index, _)| *index == wp as usize) {
                let bytes: Vec<_> = rect.into_iter().flat_map(i32::to_le_bytes).collect();
                u32::from(ctx.cpu.write_mem(lp, &bytes).is_ok())
            } else {
                0
            }
        }
        0x41c | 0x42b => 0,
        _ => return Ok(None),
    };
    let changed = text_changed
        || before.0 != bar.buttons
        || before.1 != bar.button_size
        || before.2 != bar.bitmap_size
        || before.3 != bar.bitmaps;
    if changed {
        commit_toolbar(ctx, hwnd, shell_menu, bar, strings);
    }
    Ok(Some(out))
}

/// Validate an edit before changing either the raw toolbar or its shell menu.
/// Resolve append sentinels against each projection before insertion.
enum ButtonEdit {
    Remove(usize),
    Insert(u32, [u32; 5], Vec<u16>),
    Append(Vec<[u32; 5]>, Vec<Vec<u16>>),
}
impl ButtonEdit {
    fn plan(
        msg: u32,
        wp: u32,
        len: usize,
        records: Vec<[u32; 5]>,
        mut labels: Vec<Vec<u16>>,
    ) -> Option<Self> {
        match msg {
            0x416 if (wp as usize) < len => Some(Self::Remove(wp as usize)),
            0x415 | 0x443 if len < 4096 => {
                let at = insertion_index(wp, len);
                if at > len {
                    return None;
                }
                Some(Self::Insert(wp, *records.first()?, labels.pop()?))
            }
            0x414 | 0x444 if records.len() == labels.len() && len + records.len() <= 4096 => {
                Some(Self::Append(records, labels))
            }
            _ => None,
        }
    }
    fn apply(
        self,
        bar: &mut pocket_kernel::controls::ToolbarState,
        items: Option<&mut Vec<pocket_kernel::MenuItem>>,
    ) -> bool {
        match self {
            Self::Remove(at) => {
                if items.as_ref().is_some_and(|menu| at >= menu.len()) {
                    return false;
                }
                bar.remove_button(at);
                if let Some(items) = items {
                    items.remove(at);
                }
            }
            Self::Insert(position, record, text) => {
                if items
                    .as_ref()
                    .is_some_and(|menu| insertion_index(position, menu.len()) > menu.len())
                {
                    return false;
                }
                bar.insert_button(insertion_index(position, bar.buttons.len()), record);
                if let Some(items) = items {
                    items.insert(
                        insertion_index(position, items.len()),
                        projection_from_record(record, text),
                    );
                }
            }
            Self::Append(records, labels) => {
                bar.buttons.extend_from_slice(&records);
                if let Some(items) = items {
                    items.extend(
                        records
                            .into_iter()
                            .zip(labels)
                            .map(|(record, text)| projection_from_record(record, text)),
                    );
                }
            }
        }
        true
    }
}

fn shell_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    menu: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    match msg {
        0x592 => {
            return Ok(Some(crate::aygshell::menu_bar::source_menu(
                ctx.kernel, hwnd, menu,
            )));
        }
        0x591 => {
            return Ok(Some(
                ctx.kernel
                    .menu_items
                    .get(&menu)
                    .and_then(|items| items.iter().find(|i| i.id == lp))
                    .map_or(0, |i| i.submenu),
            ));
        }
        0x41d => {
            let Some(rect) = ctx.kernel.gdi.shell_menus.item_rect(
                hwnd,
                wp as usize,
                ctx.kernel.framebuffer.width as i32,
                &ctx.kernel.menu_items,
                &ctx.kernel.gdi.shell_toolbars,
            ) else {
                return Ok(Some(0));
            };
            let bytes = rect
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>();
            return Ok(Some(u32::from(ctx.cpu.write_mem(lp, &bytes).is_ok())));
        }
        0x590 => {
            let Some(item) = ctx
                .kernel
                .menu_items
                .get_mut(&menu)
                .and_then(|items| items.iter_mut().find(|i| i.id == wp))
            else {
                return Ok(Some(0));
            };
            let old = item.submenu;
            item.submenu = lp;
            item.data = lp;
            if let Some(toolbar) = ctx.kernel.gdi.shell_toolbars.get_mut(&hwnd) {
                if let Some(record) = toolbar.state.buttons.iter_mut().find(|b| b[1] == wp) {
                    record[3] = lp;
                }
            }
            ctx.kernel.framebuffer.mark_dirty();
            return Ok(Some(old));
        }
        _ => {}
    }
    Ok(None)
}
fn set_help(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    shell: bool,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    // CE uses the low word as an image-count bound and consumes labels
    // only for image indices present on the toolbar.
    let count = if lp == 0 { 0 } else { u32::from(wp as u16) };
    let used: std::collections::BTreeSet<_> = state(ctx.kernel, hwnd)
        .unwrap()
        .buttons
        .iter()
        .filter(|b| b[2] & 0x100 == 0 && b[0] < count && b[0] < 4096)
        .map(|b| b[0])
        .collect();
    let length = used.last().map_or(0, |index| index + 1);
    let mut labels = Vec::new();
    let mut total = 0usize;
    for i in 0..length {
        if !used.contains(&i) {
            labels.push(Vec::new());
            continue;
        }
        let Some(address) = lp.checked_add(i * 4) else {
            return Ok(Some(0));
        };
        if !common_controls::accessible(ctx, address, 4, Prot::READ)? {
            return Ok(Some(0));
        }
        let pointer = ctx.cpu.read_u32_le(address)?;
        let Some(text) = common_controls::text(ctx, pointer, true)? else {
            log::debug!("CE toolbar help: unreadable string {i}/{wp} at 0x{pointer:08x}");
            return Ok(Some(0));
        };
        let text: Vec<_> = text.encode_utf16().collect();
        total += text.len();
        if text.len() > 4096 || total > 65536 {
            set_thread_error(ctx, 87);
            return Ok(Some(0));
        }
        labels.push(text);
    }
    log::debug!(
        "CE toolbar help: copied {} labels for 0x{hwnd:08x}",
        labels.len()
    );
    if shell {
        let mut state = state(ctx.kernel, hwnd).unwrap();
        state.tooltips = labels;
        ctx.kernel.gdi.shell_toolbars.entry(hwnd).or_default().state = state;
    } else {
        ctx.kernel.controls.get_mut(hwnd).unwrap().toolbar.tooltips = labels;
    }
    repaint_controls(ctx);
    Ok(Some(1))
}
struct ButtonBatch {
    records: Vec<[u32; 5]>,
    labels: Vec<Vec<u16>>,
    strings: Option<Vec<Vec<u16>>>,
}
fn read_buttons(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    shell_menu: Option<u32>,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<ButtonBatch>, KernelError> {
    let mut records = if matches!(msg, 0x414 | 0x415 | 0x443 | 0x444) {
        let n = if matches!(msg, 0x415 | 0x443) { 1 } else { wp };
        if n > 4096 {
            return Ok(None);
        }
        let Ok(b) = ctx.cpu.read_mem(lp, n * 20) else {
            return Ok(None);
        };
        b.chunks_exact(20)
            .map(|b| {
                let mut record = std::array::from_fn(|i| {
                    u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
                });
                record[2] &= 0xffff;
                record
            })
            .collect::<Vec<[u32; 5]>>()
    } else {
        Vec::new()
    };
    let mut labels = if records.is_empty() {
        Vec::new()
    } else {
        let mut labels = Vec::with_capacity(records.len());
        for record in &records {
            let pointer = record[4];
            let label = if pointer > 0xffff && pointer != u32::MAX {
                read_wstr(ctx, pointer, 4096)?
            } else {
                Vec::new()
            };
            labels.push(label);
        }
        labels
    };
    let mut strings = shell_menu.map(|menu| {
        ctx.kernel
            .gdi
            .shell_toolbars
            .get(&hwnd)
            .map(|t| t.strings.clone())
            .unwrap_or_else(|| {
                ctx.kernel
                    .menu_items
                    .get(&menu)
                    .into_iter()
                    .flatten()
                    .map(|i| i.text.clone())
                    .collect()
            })
    });
    if let Some(pool) = strings.as_mut() {
        for (record, label) in records.iter_mut().zip(&mut labels) {
            if record[4] > 0xffff && record[4] != u32::MAX {
                if pool.len() >= 4096 {
                    return Ok(None);
                }
                record[4] = pool.len() as u32;
                pool.push(label.clone());
            } else if record[4] != u32::MAX {
                *label = pool.get(record[4] as usize).cloned().unwrap_or_default();
            }
        }
    }
    Ok(Some(ButtonBatch {
        records,
        labels,
        strings,
    }))
}

fn update_button(
    ctx: &mut CallCtx<'_>,
    bar: &mut pocket_kernel::controls::ToolbarState,
    i: usize,
    shell_menu: Option<u32>,
    lp: u32,
) -> Result<Option<bool>, KernelError> {
    const TBIF_IMAGE: u32 = 0x01;
    const TBIF_TEXT: u32 = 0x02;
    const TBIF_SIZE: u32 = 0x40;
    if !common_controls::accessible(ctx, lp, 32, Prot::READ)? {
        return Ok(None);
    }
    let info = ctx.cpu.read_mem(lp, 32)?;
    let word = |offset| u32::from_le_bytes(info[offset..offset + 4].try_into().unwrap());
    let mask = word(4);
    if word(0) != 32 || mask & !(TBIF_IMAGE | TBIF_TEXT | TBIF_SIZE) != 0 {
        return Ok(None);
    }
    if mask & TBIF_TEXT != 0 {
        let Some(text) = common_controls::text(ctx, word(24), true)? else {
            return Ok(None);
        };
        let label: Vec<_> = text.encode_utf16().collect();
        if label.len() > 4096 {
            return Ok(None);
        }
        if let Some(menu) = shell_menu {
            if let Some(item) = ctx
                .kernel
                .menu_items
                .get_mut(&menu)
                .and_then(|items| items.get_mut(i))
            {
                item.text = label;
            }
        } else {
            let other_units = bar
                .labels
                .iter()
                .filter(|(index, _)| **index != i)
                .map(|(_, text)| text.len())
                .sum::<usize>();
            if other_units + label.len() > 65536 {
                return Ok(None);
            }
            if label.is_empty() {
                bar.labels.remove(&i);
            } else {
                bar.labels.insert(i, label);
            }
        }
    }
    if mask & TBIF_IMAGE != 0 {
        bar.buttons[i][0] = word(12);
    }
    if mask & TBIF_SIZE != 0 {
        bar.buttons[i][2] = (bar.buttons[i][2] & 0xffff) | (word(16) & 0xffff0000);
    }
    Ok(Some(mask & TBIF_TEXT != 0))
}

fn commit_toolbar(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    shell_menu: Option<u32>,
    bar: pocket_kernel::controls::ToolbarState,
    strings: Option<Vec<Vec<u16>>>,
) {
    if let Some(menu) = shell_menu {
        // State changes affect both menu hit testing and raw TB_GETBUTTON.
        for (item, record) in ctx
            .kernel
            .menu_items
            .entry(menu)
            .or_default()
            .iter_mut()
            .zip(&bar.buttons)
        {
            item.kind = if record[2] & 0x100 != 0 { 0x800 } else { 0 };
            let flags = ctx
                .kernel
                .menus
                .entry(menu)
                .or_default()
                .entry(item.id)
                .or_default();
            *flags = (*flags & !11)
                | if record[2] & 4 == 0 || record[2] & 8 != 0 {
                    3
                } else {
                    0
                }
                | if record[2] & 1 != 0 { 8 } else { 0 };
        }
        let toolbar = ctx.kernel.gdi.shell_toolbars.entry(hwnd).or_default();
        toolbar.state = bar;
        toolbar.strings = strings.unwrap();
        ctx.kernel.framebuffer.mark_dirty();
    } else {
        ctx.kernel.controls.get_mut(hwnd).unwrap().toolbar = bar;
        ctx.kernel.gdi.pending_window_erases.insert(hwnd);
        queue_window_paint(ctx.kernel, hwnd);
    }
}

// TB_ENABLEBUTTON through TB_INDETERMINATE and their query counterparts
// are eight messages apart and refer to the same five state bits.
fn button_mask(msg: u32) -> u32 {
    match msg {
        0x401 | 0x409 => 4,
        0x402 | 0x40a => 1,
        0x403 | 0x40b => 2,
        0x404 | 0x40c => 8,
        0x405 | 0x40d => 16,
        _ => unreachable!("outside toolbar state messages"),
    }
}

fn insertion_index(position: u32, len: usize) -> usize {
    match position {
        0xffff | u32::MAX => len,
        _ => position as usize,
    }
}

fn projection_from_record(record: [u32; 5], text: Vec<u16>) -> pocket_kernel::MenuItem {
    pocket_kernel::MenuItem {
        id: record[1],
        text: if record[0] == u32::MAX - 1 || record[2] & 0x4000 != 0 {
            text
        } else {
            Vec::new()
        },
        submenu: if record[2] & 0x800 != 0 { record[3] } else { 0 },
        data: record[3],
        kind: if record[2] & 0x100 != 0 { 0x800 } else { 0 },
        ..Default::default()
    }
}
fn state(kernel: &KernelState, hwnd: u32) -> Option<pocket_kernel::controls::ToolbarState> {
    if let Some(bar) = kernel
        .gdi
        .shell_menus
        .bars
        .get(&hwnd)
        .filter(|_| shell_projection(kernel, hwnd))
    {
        return Some(
            kernel
                .gdi
                .shell_toolbars
                .get(&hwnd)
                .map(|t| t.state.clone())
                .unwrap_or_else(|| {
                    let mut state = pocket_kernel::controls::ToolbarState::default();
                    state.bitmap_size = (16, 16);
                    state.buttons = kernel
                        .menu_items
                        .get(&bar.menu)
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .map(|(index, item)| {
                            [
                                u32::MAX - 1,
                                item.id,
                                4 | (0x18 << 8),
                                item.submenu,
                                index as u32,
                            ]
                        })
                        .collect();
                    state
                }),
        );
    }
    kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::Toolbar)
        .map(|c| c.toolbar.clone())
}
/// One service for TB_ADDBITMAP and CommandBar_AddBitmap. Resource strips are
/// privately owned, caller-provided HBITMAPs are borrowed until window teardown.
pub(crate) fn add_bitmap(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    module: u32,
    resource: u32,
    count: u32,
) -> Result<u32, KernelError> {
    let Some(mut bar) = state(ctx.kernel, hwnd) else {
        return Ok(u32::MAX);
    };
    let Some(start) = bar.bitmaps.iter().try_fold(0u32, |n, b| n.checked_add(b.1)) else {
        return Ok(u32::MAX);
    };
    if count == 0 || count > 4096 || start > 4096 - count || bar.bitmaps.len() >= 4096 {
        return Ok(u32::MAX);
    }
    let bitmap = if module == u32::MAX {
        let Some((bitmap, available, size)) = standard_bitmap(ctx, resource) else {
            return Ok(u32::MAX);
        };
        if count > available {
            ctx.kernel.gdi.delete(bitmap);
            return Ok(u32::MAX);
        }
        bar.bitmap_size = (size, size);
        bitmap
    } else if module == 0 {
        resource
    } else {
        load_bitmap_resource(ctx, module, &ResourceKey::Id(resource), false)?
    };
    if bitmap == 0 || ctx.kernel.gdi.bitmap(bitmap).is_none() {
        return Ok(u32::MAX);
    }
    bar.bitmaps.push((bitmap, count));
    if shell_projection(ctx.kernel, hwnd) {
        let initial_strings = ctx
            .kernel
            .gdi
            .shell_menus
            .bars
            .get(&hwnd)
            .and_then(|b| ctx.kernel.menu_items.get(&b.menu))
            .into_iter()
            .flatten()
            .map(|i| i.text.clone())
            .collect::<Vec<_>>();
        let owner = ctx
            .kernel
            .gdi
            .shell_toolbars
            .entry(hwnd)
            .or_insert_with(|| pocket_kernel::shell_menu::Toolbar {
                strings: initial_strings,
                ..Default::default()
            });
        owner.state = bar;
        if module != 0 {
            owner.owned_bitmaps.push(bitmap);
        }
        ctx.kernel.framebuffer.mark_dirty();
    } else {
        if module != 0 {
            ctx.kernel
                .window_extra
                .insert((hwnd, -65536 - bar.bitmaps.len() as i32), bitmap);
        }
        ctx.kernel.controls.get_mut(hwnd).unwrap().toolbar = bar;
        queue_window_paint(ctx.kernel, hwnd);
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::{controls::ControlClass, DispatchOutcome};
    use pocket_pe::{ResourceEntry, ResourceKey};
    fn value(out: DispatchOutcome) -> u32 {
        let DispatchOutcome::ReturnedR0(v) = out else {
            panic!("unexpected callback")
        };
        v
    }

    #[test]
    fn wrapped_toolbar_uses_the_same_rows_for_item_rect_and_input() {
        let (mut cpu, mut k, mut d) = setup();
        let hwnd = k.controls.create(
            7,
            ControlClass::Toolbar,
            1,
            String::new(),
            0x50000000,
            0,
            0,
            48,
            44,
        );
        k.controls.get_mut(hwnd).unwrap().toolbar.buttons =
            vec![[0, 80, 4, 0, 0], [1, 81, 4 | 0x20, 0, 0], [2, 82, 4, 0, 0]];
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "DefWindowProcW",
                &[hwnd, 0x41d, 2, 0x2200]
            )),
            1
        );
        assert_eq!(cpu.read_u32_le(0x2200).unwrap(), 0);
        assert_eq!(cpu.read_u32_le(0x2204).unwrap(), 22);
        assert_eq!(cpu.read_u32_le(0x2208).unwrap(), 24);
        assert_eq!(cpu.read_u32_le(0x220c).unwrap(), 44);
        k.controls.pointer_down(10, 30);
        assert!(matches!(
            k.controls.pointer_up(10, 30),
            Some(pocket_kernel::controls::ControlAction::Clicked { id: 82, .. })
        ));
    }

    #[test]
    fn classic_shell_bar_is_visible_before_any_popup_opens() {
        let (mut cpu, mut k, mut d) = setup();
        let (width, height) = (k.framebuffer.width as i32, k.framebuffer.height as i32);
        k.window_aux.classic.enabled = true;
        k.activate_preserving_focus(7);
        k.window_styles.insert(7, (0x10000000, 0));
        k.window_visibility.insert(7, true);
        k.window_classes.insert(7, "Frame".into());
        k.window_rects.insert(7, (0, 0, width, height - 26));
        let info = [32u32, 7, 1 | 8, 0, 0, 0, 0, 0];
        cpu.write_mem(
            0x2000,
            &info
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "aygshell.dll",
                "SHCreateMenuBar",
                &[0x2000]
            )),
            1
        );
        let hwnd = cpu.read_u32_le(0x201c).unwrap();
        let sample = ((height - 5) * width + 10) as usize * 2;
        let background = k.gdi.shell_menus.bars[&hwnd].background.to_le_bytes();
        assert_eq!(
            &k.window_presentation_framebuffer().unwrap().pixels[sample..sample + 2],
            &background
        );
        k.window_visibility.insert(hwnd, false);
        assert_ne!(
            &k.window_presentation_framebuffer().unwrap().pixels[sample..sample + 2],
            &background
        );
    }

    #[test]
    fn checkbutton_updates_exclusive_group_records_and_shell_projection() {
        for shell in [false, true] {
            let (mut cpu, mut k, mut d) = setup();
            let hwnd = if shell {
                k.window_classes.insert(7, "Frame".into());
                let info = [32u32, 7, 1, 0, 0, 0, 0, 0];
                cpu.write_mem(
                    0x2000,
                    &info
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
                assert_eq!(
                    value(call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "aygshell.dll",
                        "SHCreateMenuBar",
                        &[0x2000]
                    )),
                    1
                );
                cpu.read_u32_le(0x201c).unwrap()
            } else {
                k.controls.create(
                    7,
                    ControlClass::Toolbar,
                    1,
                    String::new(),
                    0x50000000,
                    0,
                    0,
                    120,
                    22,
                )
            };
            let records = [
                [0u32, 81, 0x605, 0, 0],
                [1, 42, 0x604, 0, 0],
                [2, 19, 0x604, 0, 0],
            ];
            cpu.write_mem(
                0x2200,
                &records
                    .into_iter()
                    .flatten()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            assert_eq!(
                value(call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "SendMessageW",
                    &[hwnd, 0x414, 3, 0x2200]
                )),
                1
            );
            for selected in [42, 19, 81, 81] {
                assert_eq!(
                    value(call(
                        &mut cpu,
                        &mut k,
                        &mut d,
                        "coredll.dll",
                        "SendMessageW",
                        &[hwnd, 0x402, selected, 1]
                    )),
                    1
                );
                for id in [81, 42, 19] {
                    assert_eq!(
                        value(call(
                            &mut cpu,
                            &mut k,
                            &mut d,
                            "coredll.dll",
                            "SendMessageW",
                            &[hwnd, 0x40a, id, 0]
                        )),
                        u32::from(id == selected)
                    );
                    if shell {
                        let menu = k.gdi.shell_menus.bars[&hwnd].menu;
                        assert_eq!(k.menus[&menu][&id] & 8, if id == selected { 8 } else { 0 });
                    }
                }
            }
        }
    }

    fn resource(cpu: &mut dyn Cpu, k: &mut pocket_kernel::KernelState) {
        let mut dib = vec![0u8; 40 + 32 * 16 * 3];
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&32i32.to_le_bytes());
        dib[8..12].copy_from_slice(&16i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        for y in 0..16 {
            for x in 0..32 {
                let at = 40 + (y * 32 + x) * 3;
                dib[at..at + 3].copy_from_slice(if x < 16 { &[0, 0, 255] } else { &[0, 255, 0] });
            }
        }
        k.image_base = 0x1000;
        k.resources.push(ResourceEntry {
            ty: ResourceKey::Id(2),
            name: ResourceKey::Id(99),
            native_leaves: Vec::new(),
            data_rva: 0x2000,
            size: dib.len() as u32,
            codepage: 0,
        });
        cpu.write_mem(0x3000, &dib).unwrap();
    }
    #[test]
    fn command_bitmap_returns_real_indices_rejects_missing_resources_and_releases_only_owned_strips(
    ) {
        let (mut cpu, mut k, mut d) = setup();
        resource(&mut cpu, &mut k);
        let hwnd = k.controls.create(
            7,
            ControlClass::Toolbar,
            10,
            String::new(),
            0x50000000,
            0,
            0,
            80,
            24,
        );
        let borrowed = k.gdi.create_compatible_bitmap(16, 16);
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "commctrl.dll",
                "ord:5",
                &[hwnd, 0x10000000, 99, 2, 0, 0]
            )),
            0
        );
        let owned = k.controls.get(hwnd).unwrap().toolbar.bitmaps[0].0;
        assert_ne!(owned, 0);
        assert_ne!(owned, borrowed);
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "commctrl.dll",
                "ord:5",
                &[hwnd, 0, borrowed, 1, 0, 0]
            )),
            2
        );
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "commctrl.dll",
                "ord:5",
                &[hwnd, 0x10000000, 100, 1, 0, 0]
            )),
            u32::MAX
        );
        assert_eq!(k.controls.get(hwnd).unwrap().toolbar.bitmaps.len(), 2);
        k.discard_toolbar(hwnd);
        assert!(k.gdi.bitmap(owned).is_none());
        assert!(k.gdi.bitmap(borrowed).is_some());
    }
    #[test]
    fn shell_toolbar_keeps_button_records_images_labels_and_disabled_hit_targets() {
        let (mut cpu, mut k, mut d) = setup();
        resource(&mut cpu, &mut k);
        k.window_classes.insert(7, "Frame".into());
        let info = [32u32, 7, 1, 0, 0, 0, 0, 0];
        cpu.write_mem(
            0x2000,
            &info
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "aygshell.dll",
                "SHCreateMenuBar",
                &[0x2000]
            )),
            1
        );
        let hwnd = cpu.read_u32_le(0x201c).unwrap();
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "commctrl.dll",
                "ord:5",
                &[hwnd, 0x10000000, 99, 2, 0, 0]
            )),
            0
        );
        // A zero high word denotes a string-pool index in the toolbar ABI.
        cpu.map_region(
            0x10000,
            0x1000,
            pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE,
        )
        .unwrap();
        cpu.write_mem(0x10000, &[71, 0, 111, 0, 0, 0]).unwrap();
        let record = [1u32, 81, 4, 0x1234, 0x10000];
        cpu.write_mem(
            0x2200,
            &record
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SendMessageW",
                &[hwnd, 0x414, 1, 0x2200]
            )),
            1
        );
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "SendMessageW",
                &[hwnd, 0x417, 0, 0x2400]
            )),
            1
        );
        assert_eq!(
            cpu.read_mem(0x2400, 16).unwrap(),
            cpu.read_mem(0x2200, 16).unwrap()
        );
        assert_eq!(cpu.read_u32_le(0x2410).unwrap(), 0);
        cpu.write_mem(0x10000, &[0; 6]).unwrap();
        assert_eq!(k.gdi.shell_toolbars[&hwnd].strings, vec![vec![71, 111]]);
        let menu = k.gdi.shell_menus.bars[&hwnd].menu;
        assert_eq!(k.menu_items[&menu][0].data, 0x1234);
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "coredll.dll",
            "SendMessageW",
            &[hwnd, 0x401, 81, 0],
        );
        assert_eq!(k.menus[&menu][&81] & 3, 3);
        let mut frame = pocket_kernel::Framebuffer::new(240, 320);
        k.gdi.shell_menus.render(
            hwnd,
            &mut pocket_kernel::gdi::Surface::Screen(&mut frame),
            &k.gdi,
            &k.menu_items,
            &k.menus,
        );
        assert_eq!(
            u16::from_le_bytes(
                frame.pixels[(299 * 240 + 4) * 2..(299 * 240 + 4) * 2 + 2]
                    .try_into()
                    .unwrap()
            ),
            0x07e0
        );
    }
}

#[cfg(test)]
mod toolbar_contract_tests {
    use super::*;

    #[test]
    fn query_and_update_share_the_same_state_bit() {
        for (msg, mask) in (0x401..=0x405).zip([4, 1, 2, 8, 16]) {
            assert_eq!(button_mask(msg), mask);
            assert_eq!(button_mask(msg + 8), mask);
        }
    }

    #[test]
    fn both_append_sentinels_follow_the_current_projection_length() {
        for len in [0, 1, 4095, 4096] {
            assert_eq!(insertion_index(0xffff, len), len);
            assert_eq!(insertion_index(u32::MAX, len), len);
            assert_eq!(insertion_index(12, len), 12);
        }
    }

    #[test]
    fn edits_keep_shell_order_and_raw_ids_in_sync() {
        let mut bar = pocket_kernel::controls::ToolbarState::default();
        let mut items = Vec::new();
        for (msg, pos, id) in [
            (0x414, 1, 1),
            (0x443, 0, 2),
            (0x415, 0xffff, 3),
            (0x416, 1, 0),
        ] {
            let record = [0, id, 0x4000, 0, 0];
            let edit = ButtonEdit::plan(
                msg,
                pos,
                bar.buttons.len(),
                vec![record],
                vec![vec![id as u16]],
            )
            .unwrap();
            assert!(edit.apply(&mut bar, Some(&mut items)));
            assert!(bar
                .buttons
                .iter()
                .map(|r| r[1])
                .eq(items.iter().map(|item| item.id)));
        }
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, [2]);
        assert_eq!(items[1].text, [3]);
    }

    #[test]
    fn invalid_edits_are_rejected_before_projection() {
        assert!(ButtonEdit::plan(0x416, 1, 1, vec![], vec![]).is_none());
        assert!(ButtonEdit::plan(0x443, 2, 1, vec![[0; 5]], vec![vec![]]).is_none());
        assert!(ButtonEdit::plan(0x444, 1, 4096, vec![[0; 5]], vec![vec![]]).is_none());
    }

    #[test]
    fn missing_shell_entry_does_not_remove_the_raw_button() {
        let mut bar = pocket_kernel::controls::ToolbarState::default();
        bar.buttons.push([0; 5]);
        let edit = ButtonEdit::plan(0x416, 0, 1, vec![], vec![]).unwrap();
        assert!(!edit.apply(&mut bar, Some(&mut Vec::new())));
        assert_eq!(bar.buttons, [[0; 5]]);
    }
}
