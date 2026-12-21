//! Command bars reuse toolbar resources and shell popup routing. Rebar layout
//! stores copied labels/scalars; notifications queue host requests, never raw pointers.
use super::*;
use pocket_kernel::controls::bars::RebarBand;
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn fail(ctx: &mut CallCtx<'_>, e: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, e);
    ret(0)
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (ord, name, f) in [
        (3, "CommandBar_Create", create as crate::Handler),
        (4, "CommandBar_Show", show),
        (5, "CommandBar_AddBitmap", add_bitmap),
        (6, "CommandBar_InsertComboBox", insert_combo),
        (7, "CommandBar_InsertControl", insert_control),
        (8, "CommandBar_InsertMenubar", insert_menu),
        (9, "CommandBar_GetMenu", get_menu),
        (10, "CommandBar_AddAdornments", adorn),
        (11, "CommandBar_GetItemWindow", get_item),
        (12, "CommandBar_Height", height),
        (36, "CommandBands_Create", create_bands),
        (37, "CommandBands_AddBands", add_bands),
        (38, "CommandBands_GetCommandBar", get_bar),
        (39, "CommandBands_AddAdornments", adorn_bands),
        (40, "CommandBands_Show", show),
        (41, "CommandBands_GetRestoreInformation", restore_info),
        (42, "CommandBar_InsertMenubarEx", insert_menu_ex),
        (43, "CommandBar_DrawMenuBar", draw_menu),
        (44, "CommandBar_AlignAdornments", align),
    ] {
        d.register_handler("commctrl.dll", name, f);
        d.register_handler("commctrl.dll", &format!("ord:{ord}"), f);
    }
}
fn child(
    ctx: &mut CallCtx<'_>,
    parent: u32,
    class: ControlClass,
    id: u32,
    h: i32,
) -> Result<u32, KernelError> {
    let Some((w, _)) = window_client_size(ctx.kernel, parent) else {
        set_thread_error(ctx, 1400);
        return Ok(0);
    };
    if window_thread(ctx.kernel, parent) != ctx.kernel.current_thread {
        set_thread_error(ctx, 5);
        return Ok(0);
    }
    let hwnd = ctx
        .kernel
        .controls
        .create(parent, class, id, String::new(), 0x50000000, 0, 0, w, h);
    ctx.kernel
        .window_threads
        .insert(hwnd, ctx.kernel.current_thread);
    Ok(hwnd)
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (p, id) = (ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    ret(child(ctx, p, ControlClass::Toolbar, id, 24)?)
}
fn create_bands(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (p, id, style) = (ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let image_list = ctx.arg_u32(4)?;
    if image_list != 0 && !ctx.kernel.gdi.image_lists.contains_key(&image_list) {
        return fail(ctx, 6);
    }
    let h = child(ctx, p, ControlClass::Rebar, id, 0)?;
    if let Some(c) = ctx.kernel.controls.get_mut(h) {
        c.style |= style;
        c.rebar.command_bands = true;
        c.rebar.image_list = image_list;
    }
    ret(h)
}
fn show(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, on) = (ctx.arg_u32(0)?, ctx.arg_u32(1)? != 0);
    let Some(c) = ctx.kernel.controls.get_mut(h) else {
        return fail(ctx, 1400);
    };
    c.visible = on;
    c.style = (c.style & !0x10000000) | if on { 0x10000000 } else { 0 };
    repaint_controls(ctx);
    ret(1)
}
fn fields() -> [(u32, &'static [usize]); 11] {
    [
        (1, &[2]),
        (2, &[3, 4]),
        (4, &[5, 6]),
        (8, &[7]),
        (16, &[8]),
        (32, &[9, 10, 14, 15, 16]),
        (64, &[11]),
        (128, &[12]),
        (256, &[13]),
        (512, &[17]),
        (1024, &[18]),
    ]
}
fn band(
    ctx: &mut CallCtx<'_>,
    p: u32,
    wide: bool,
) -> Result<Option<(RebarBand, u32)>, KernelError> {
    if !common_controls::accessible(ctx, p, 8, Prot::READ)? {
        return Ok(None);
    }
    let size = ctx.cpu.read_u32_le(p)?;
    let mask = ctx.cpu.read_u32_le(p + 4)?;
    if !(56..=76).contains(&size) || !size.is_multiple_of(4) || mask & !0x77f != 0 {
        set_thread_error(ctx, 87);
        return Ok(None);
    }
    if !common_controls::accessible(ctx, p, size, Prot::READ)? {
        return Ok(None);
    }
    let raw = ctx.cpu.read_mem(p, size)?;
    let mut b = RebarBand::default();
    b.info[0] = size;
    b.info[1] = mask;
    for (bit, items) in fields() {
        if mask & bit != 0 {
            for &i in items {
                if i * 4 + 4 <= raw.len() {
                    b.info[i] = u32::from_le_bytes(raw[i * 4..i * 4 + 4].try_into().unwrap());
                }
            }
        }
    }
    if mask & 1 != 0 && b.info[2] & !0x13f != 0 {
        set_thread_error(ctx, 50);
        return Ok(None);
    }
    if mask & 128 != 0 && b.info[12] != 0 {
        set_thread_error(ctx, 50);
        return Ok(None);
    }
    if mask & 4 != 0 {
        let Some(text) = common_controls::text(ctx, b.info[5], wide)? else {
            return Ok(None);
        };
        b.text = text.encode_utf16().collect();
        if b.text.len() > 4096 {
            set_thread_error(ctx, 87);
            return Ok(None);
        }
    }
    b.info[5] = 0;
    b.info[6] = 0;
    Ok(Some((b, size)))
}
fn valid_child(k: &KernelState, owner: u32, child: u32) -> bool {
    if child == 0 {
        return true;
    }
    if child == owner
        || k.controls.get(child).is_none()
        || window_thread(k, child) != window_thread(k, owner)
    {
        return false;
    }
    if k.controls.window_handles().any(|h| {
        h != owner
            && k.controls.get(h).is_some_and(|c| {
                c.class == ControlClass::Rebar && c.rebar.bands.iter().any(|b| b.info[8] == child)
            })
    }) {
        return false;
    }
    let mut h = owner;
    for _ in 0..128 {
        if h == child {
            return false;
        }
        h = k.controls.get(h).map_or(0, |c| c.parent);
        if h == 0 {
            return true;
        }
    }
    false
}
pub(super) fn layout(ctx: &mut CallCtx<'_>, hwnd: u32) -> Result<bool, KernelError> {
    let Some(c) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::Rebar)
    else {
        return Ok(false);
    };
    let mut owned = std::collections::HashSet::new();
    if c.rebar
        .bands
        .iter()
        .any(|b| b.info[8] != 0 && !owned.insert(b.info[8]))
    {
        set_thread_error(ctx, 87);
        return Ok(false);
    }
    let (width, old, parent, id) = (c.w.max(1), c.h, c.parent, c.id);
    let image_width = ctx
        .kernel
        .gdi
        .image_lists
        .get(&c.rebar.image_list)
        .map_or(0, |l| l.width.min(4096) as i32);
    let mut planned = c.rebar.bands.clone();
    let (mut x, mut y, mut row) = (0i32, 0i32, 0i32);
    for b in &mut planned {
        if !valid_child(ctx.kernel, hwnd, b.info[8]) {
            set_thread_error(ctx, 87);
            return Ok(false);
        }
        if b.info[2] & 8 != 0 {
            b.rect = [0; 4];
            continue;
        }
        let preferred = ctx.kernel.controls.get(b.info[8]).map_or(0, |c| {
            if c.class == ControlClass::Toolbar && c.toolbar.native_paint {
                ctx.kernel
                    .gdi
                    .shell_menus
                    .preferred_width(b.info[8], &ctx.kernel.menu_items)
            } else if c.class == ControlClass::Toolbar {
                c.toolbar
                    .buttons
                    .iter()
                    .filter(|b| b[2] & 8 == 0)
                    .map(|b| c.toolbar.button_width(b))
                    .sum::<i32>()
            } else {
                // The rebar itself resizes this child. Feeding that assigned
                // width back as its preferred size prevents later bands from
                // sharing the row. The band's copied minimum is authoritative.
                b.info[9].min(4096) as i32
            }
        });
        let w = (b.info[11].min(4096) as i32)
            .max(b.info[9].min(4096) as i32)
            .max(preferred.saturating_add(b.header_width(image_width)))
            .max(b.header_width(image_width))
            .max(1)
            .min(width);
        let h =
            (b.info[10].min(4096) as i32).max(ctx.kernel.controls.get(b.info[8]).map_or(24, |c| {
                if c.class == ControlClass::ComboBox {
                    c.choice_window_height()
                } else {
                    c.h.max(1)
                }
            }));
        if x != 0 && (b.info[2] & 1 != 0 || x.saturating_add(w) > width) {
            y = y.saturating_add(row);
            x = 0;
            row = 0;
        }
        b.rect = [x, y, x.saturating_add(w), y.saturating_add(h)];
        x = x.saturating_add(w);
        row = row.max(h);
    }
    // Each row assigns spare width to its last resizable band. Fixed trailing
    // bands (for example adornments) keep their width and move to the row edge.
    let mut rows = std::collections::BTreeMap::<i32, Vec<usize>>::new();
    for (index, band) in planned.iter().enumerate() {
        if band.info[2] & 8 == 0 {
            rows.entry(band.rect[1]).or_default().push(index);
        }
    }
    for indices in rows.values() {
        let last = *indices.last().unwrap();
        let spare = width.saturating_sub(planned[last].rect[2]).max(0);
        if let Some(position) = indices.iter().rposition(|&i| planned[i].info[2] & 2 == 0) {
            planned[indices[position]].rect[2] += spare;
            for &i in &indices[position + 1..] {
                planned[i].rect[0] += spare;
                planned[i].rect[2] += spare;
            }
        }
    }
    let height = y.saturating_add(row);
    let native = planned
        .iter()
        .filter(|b| {
            ctx.kernel
                .window_procs
                .get(&b.info[8])
                .is_some_and(|p| *p != 0)
        })
        .count();
    if ctx
        .kernel
        .posted_messages
        .len()
        .saturating_add(native)
        .saturating_add(usize::from(height != old))
        > 256
    {
        set_thread_error(ctx, 1816);
        return Ok(false);
    }
    ctx.kernel.controls.get_mut(hwnd).unwrap().rebar.bands = planned.clone();
    ctx.kernel.controls.get_mut(hwnd).unwrap().h = height;
    for b in planned {
        let h = b.info[8];
        let previous = window_client_size(ctx.kernel, h);
        let reparented = ctx.kernel.controls.get(h).is_some_and(|c| c.parent != hwnd);
        if let Some(c) = ctx.kernel.controls.get_mut(h) {
            c.parent = hwnd;
            let header = b
                .header_width(image_width)
                .min(b.rect[2].saturating_sub(b.rect[0]))
                .max(0);
            c.x = b.rect[0].saturating_add(header);
            c.y = b.rect[1];
            c.w = b.rect[2].saturating_sub(c.x);
            c.h = b.rect[3] - b.rect[1];
            c.visible = b.info[2] & 8 == 0;
        }
        if reparented {
            // Adopted controls may predate their new container. Raise them in
            // its sibling order, so painting and hit testing agree after the
            // parent transition instead of the rebar covering its own child.
            ctx.kernel.controls.set_child_z_order(h, 0);
        }
        if ctx.kernel.window_parents.contains_key(&h) {
            ctx.kernel.window_parents.insert(h, hwnd);
        }
        if let Some(c) = ctx.kernel.controls.get(h) {
            if ctx.kernel.window_rects.contains_key(&h) {
                ctx.kernel.window_rects.insert(h, (c.x, c.y, c.w, c.h));
            }
        }
        choice_controls::layout_edit(ctx.kernel, h);
        resize_window_dc(ctx.kernel, h);
        if previous != window_client_size(ctx.kernel, h)
            && ctx.kernel.window_procs.get(&h).is_some_and(|p| *p != 0)
        {
            if let Some((w, hgt)) = window_client_size(ctx.kernel, h) {
                queue_window_size(ctx.kernel, h, w, hgt);
            }
        }
    }
    if height != old
        && ctx
            .kernel
            .window_procs
            .get(&parent)
            .is_some_and(|p| *p != 0)
    {
        ctx.kernel
            .posted_messages
            .push_back((hwnd, common_controls::CHANGE, (-831i32) as u32, id));
    }
    repaint_controls(ctx);
    Ok(true)
}
fn add_bands(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (hwnd, count, mut p) = (ctx.arg_u32(0)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?);
    let Some(c) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::Rebar)
    else {
        return fail(ctx, 1400);
    };
    if count > 256 || c.rebar.bands.len() + count as usize > 256 {
        return fail(ctx, 87);
    }
    let old = c.rebar.clone();
    let mut added = Vec::new();
    for _ in 0..count {
        let Some((b, n)) = band(ctx, p, true)? else {
            return ret(0);
        };
        if !valid_child(ctx.kernel, hwnd, b.info[8]) {
            return fail(ctx, 87);
        }
        added.push(b);
        let Some(next) = p.checked_add(n) else {
            return fail(ctx, 87);
        };
        p = next;
    }
    let mut made = Vec::new();
    for b in &mut added {
        if b.info[8] == 0 {
            let h = child(ctx, hwnd, ControlClass::Toolbar, b.info[13], 24)?;
            if h == 0 {
                for h in made {
                    discard_window_metadata(ctx, &h)?;
                }
                return ret(0);
            }
            made.push(h);
            b.info[8] = h;
        }
    }
    ctx.kernel
        .controls
        .get_mut(hwnd)
        .unwrap()
        .rebar
        .bands
        .extend(added);
    if !layout(ctx, hwnd)? {
        ctx.kernel.controls.get_mut(hwnd).unwrap().rebar = old;
        for h in made {
            discard_window_metadata(ctx, &h)?;
        }
        return ret(0);
    }
    ret(1)
}
fn get_bar(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, i) = (ctx.arg_u32(0)?, ctx.arg_u32(1)? as usize);
    ret(ctx
        .kernel
        .controls
        .get(h)
        .and_then(|c| c.rebar.bands.get(i))
        .map_or(0, |b| b.info[8]))
}
fn menu_bar_at(kernel: &KernelState, hwnd: u32, index: usize) -> Option<u32> {
    let child = kernel
        .controls
        .get(hwnd)
        .and_then(|c| c.toolbar.buttons.get(index))
        .filter(|button| button[2] & 0x100 != 0)
        .map(|button| button[3]);
    child
        .filter(|child| {
            kernel
                .gdi
                .shell_menus
                .bars
                .get(child)
                .is_some_and(|bar| bar.menu != 0)
        })
        .or_else(|| {
            kernel
                .gdi
                .shell_menus
                .bars
                .get(&hwnd)
                .filter(|bar| bar.menu != 0)
                .map(|_| hwnd)
        })
}

fn get_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, index) = (ctx.arg_u32(0)?, ctx.arg_u32(1)? as u16 as usize);
    ret(menu_bar_at(ctx.kernel, h, index)
        .map_or(0, |bar| ctx.kernel.gdi.shell_menus.bars[&bar].menu))
}
fn height(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    ret(ctx.kernel.controls.get(h).map_or(0, |c| c.h.max(0) as u32))
}
fn get_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, index) = (ctx.arg_u32(0)?, ctx.arg_u32(1)? as usize);
    // CE returns TB_GETBUTTON(index).dwData only when it names a live HWND.
    // Control IDs and menu handles are not interchangeable with that index.
    let child = ctx
        .kernel
        .controls
        .get(h)
        .filter(|c| c.class == ControlClass::Toolbar)
        .and_then(|c| c.toolbar.buttons.get(index))
        .map_or(0, |button| button[3]);
    ret(
        if child != 0
            && (ctx.kernel.controls.get(child).is_some()
                || ctx.kernel.window_classes.contains_key(&child))
        {
            child
        } else {
            0
        },
    )
}

fn attach(ctx: &mut CallCtx<'_>, h: u32, menu: u32) -> Result<DispatchOutcome, KernelError> {
    let Some(c) = ctx
        .kernel
        .controls
        .get(h)
        .filter(|c| c.class == ControlClass::Toolbar)
    else {
        return fail(ctx, 1400);
    };
    if menu != 0
        && ctx
            .kernel
            .gdi
            .shell_menus
            .bars
            .get(&h)
            .is_none_or(|b| b.menu == 0)
        && (!c.toolbar.buttons.is_empty() || !c.toolbar.bitmaps.is_empty())
    {
        return fail(ctx, 50);
    }
    if menu != 0 && !ctx.kernel.menu_items.contains_key(&menu) {
        return fail(ctx, 1401);
    }
    let mut owner = c.parent;
    for _ in 0..128 {
        let Some(c) = ctx.kernel.controls.get(owner) else {
            break;
        };
        owner = c.parent;
    }
    ctx.kernel.refresh_control_visibility();
    let bounds = ctx
        .kernel
        .controls
        .screen_rect(h)
        .map(|r| [r.0, r.1, r.0.saturating_add(r.2), r.1.saturating_add(r.3)]);
    let close = ctx
        .kernel
        .gdi
        .shell_menus
        .bars
        .get(&h)
        .is_some_and(|b| b.close_button);
    ctx.kernel.gdi.shell_menus.bars.insert(
        h,
        pocket_kernel::shell_menu::Bar {
            owner,
            menu,
            sip: false,
            background: colorref_to_rgb565(ctx.kernel.gdi.system_color(4)),
            bounds,
            close_button: close,
        },
    );
    ctx.kernel.controls.get_mut(h).unwrap().toolbar.native_paint = menu != 0;
    repaint_controls(ctx);
    ret(1)
}
fn insert_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, m, id, index) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    );
    if ctx
        .kernel
        .controls
        .get(h)
        .is_none_or(|c| c.class != ControlClass::Toolbar)
    {
        return fail(ctx, 1400);
    }
    if id > 65535 {
        return fail(ctx, 50);
    }
    let Some((entry, base)) = lookup_resource(
        ctx.kernel,
        m,
        &ResourceKey::Id(4),
        &ResourceKey::Id(id & 65535),
    ) else {
        return fail(ctx, 1812);
    };
    let raw = ctx.cpu.read_mem(
        base.checked_add(entry.data_rva)
            .ok_or_else(|| KernelError::Loader("menu resource overflow".into()))?,
        entry.size,
    )?;
    let Some(menu) = menu_api::from_bytes(ctx.kernel, &raw) else {
        return fail(ctx, 87);
    };
    let result = insert_menu_handle(ctx, h, menu, index, true);
    if !matches!(result, Ok(DispatchOutcome::ReturnedR0(1))) {
        ctx.kernel.destroy_owned_menu(menu);
    }
    result
}

fn insert_menu_handle(
    ctx: &mut CallCtx<'_>,
    bar: u32,
    menu: u32,
    index: u32,
    owned: bool,
) -> Result<DispatchOutcome, KernelError> {
    let Some(toolbar) = ctx
        .kernel
        .controls
        .get(bar)
        .filter(|c| c.class == ControlClass::Toolbar)
    else {
        return fail(ctx, 1400);
    };
    let Some(items) = ctx.kernel.menu_items.get(&menu) else {
        return fail(ctx, 1401);
    };
    let standalone = ctx
        .kernel
        .gdi
        .shell_menus
        .bars
        .get(&bar)
        .is_some_and(|b| b.menu != 0)
        || (toolbar.toolbar.buttons.is_empty() && toolbar.toolbar.bitmaps.is_empty());
    let target = if standalone {
        bar
    } else {
        // The parent retains its regular buttons, images and command routing.
        let width = pocket_kernel::shell_menu::ShellMenus::menu_title_width(items).max(1) as u32;
        match insert_child(ctx, bar, ControlClass::Toolbar, width, 0, u32::MAX, index)? {
            DispatchOutcome::ReturnedR0(child) if child != 0 => child,
            outcome => return Ok(outcome),
        }
    };
    let result = attach(ctx, target, menu)?;
    if result == DispatchOutcome::ReturnedR0(1) {
        use pocket_kernel::window_aux::SHELL_BAR_OWNED_ROOT;
        let key = (target, SHELL_BAR_OWNED_ROOT);
        let previous = ctx.kernel.window_extra.remove(&key);
        if owned || previous == Some(menu) {
            ctx.kernel.window_extra.insert(key, menu);
        }
        if let Some(previous) = previous.filter(|&root| root != menu) {
            ctx.kernel.destroy_owned_menu(previous);
        }
    }
    Ok(result)
}
fn insert_menu_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(1)? == 0 {
        let h = ctx.arg_u32(0)?;
        let m = ctx.arg_u32(2)?;
        let index = ctx.arg_u32(3)?;
        insert_menu_handle(ctx, h, m, index, false)
    } else {
        insert_menu(ctx)
    }
}
fn draw_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let index = ctx.arg_u32(1)? as u16 as usize;
    if menu_bar_at(ctx.kernel, h, index).is_none() {
        return fail(ctx, 1400);
    }
    repaint_controls(ctx);
    ret(1)
}
fn add_bitmap(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // CE6's original implementation ignores these two reserved trailing
    // fields. Stock applications pass legacy dimensions there (16 or 18);
    // rejecting them aborts otherwise valid toolbar initialization.
    let args = [
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    ];
    ret(toolbar::add_bitmap(
        ctx, args[0], args[1], args[2], args[3],
    )?)
}
fn insert_child(
    ctx: &mut CallCtx<'_>,
    h: u32,
    class: ControlClass,
    w: u32,
    style: u32,
    id: u32,
    index: u32,
) -> Result<DispatchOutcome, KernelError> {
    let Some(c) = ctx
        .kernel
        .controls
        .get(h)
        .filter(|c| c.class == ControlClass::Toolbar)
    else {
        return fail(ctx, 1400);
    };
    let i = if index & 65535 == 65535 {
        c.toolbar.buttons.len()
    } else {
        (index & 65535) as usize
    };
    if w == 0 || w > 4096 || i > c.toolbar.buttons.len() || c.toolbar.buttons.len() >= 4096 {
        return fail(ctx, 87);
    }
    let x = c.toolbar.buttons[..i]
        .iter()
        .map(|b| c.toolbar.button_width(b))
        .sum();
    let height = c.toolbar.button_size.1;
    let control = child(ctx, h, class, id, height)?;
    if control == 0 {
        return ret(0);
    }
    let c = ctx.kernel.controls.get_mut(control).unwrap();
    c.x = x;
    c.w = w as i32;
    c.style |= style;
    ctx.kernel
        .controls
        .get_mut(h)
        .unwrap()
        .toolbar
        .insert_button(i, [w, 0, 0x104, control, 0]);
    repaint_controls(ctx);
    ret(control)
}
fn insert_combo(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, w, s, id, i) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
    );
    insert_child(ctx, h, ControlClass::ComboBox, w, s, id, i)
}
fn insert_control(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, p, w, s, id, i) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
        ctx.arg_u32(6)?,
    );
    let Some(name) = common_controls::text(ctx, p, true)? else {
        return ret(0);
    };
    let Some(class) = ControlClass::from_class_name(&name) else {
        return fail(ctx, 1411);
    };
    insert_child(ctx, h, class, w, s, id, i)
}
fn adorn(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    // The handheld command bar uses the high nibble for OK and the
    // low help flags for Help. Close is always present.
    const OK_FLAGS: u32 = 0xf000;
    const HELP_FLAGS: u32 = 0x000b;
    let flags = ctx.arg_u32(1)?;
    if flags & !(OK_FLAGS | HELP_FLAGS) != 0 {
        return fail(ctx, 50);
    }
    let menu = ctx
        .kernel
        .gdi
        .shell_menus
        .bars
        .get(&h)
        .map_or(0, |b| b.menu);
    let result = attach(ctx, h, menu)?;
    if result == DispatchOutcome::ReturnedR0(1) {
        ctx.kernel.gdi.shell_menus.set_command_bar_adornments(
            h,
            flags & OK_FLAGS != 0,
            flags & HELP_FLAGS != 0,
        );
        repaint_controls(ctx);
    }
    Ok(result)
}
fn adorn_bands(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .controls
        .get(h)
        .is_none_or(|c| c.class != ControlClass::Rebar)
    {
        return fail(ctx, 1400);
    }
    let old = ctx.kernel.controls.get(h).unwrap().rebar.clone();
    if old.bands.len() >= 256 || ctx.kernel.posted_messages.len() >= 256 {
        return fail(ctx, 1816);
    }
    let bar = child(ctx, h, ControlClass::Toolbar, u32::MAX, 24)?;
    if bar == 0 {
        return ret(0);
    }
    attach(ctx, bar, 0)?;
    ctx.kernel
        .gdi
        .shell_menus
        .bars
        .get_mut(&bar)
        .unwrap()
        .close_button = true;
    let mut b = RebarBand::default();
    b.info[0] = 76;
    b.info[1] = 0x151;
    // The Close adornment is a fixed-width band, not the row's stretch target.
    b.info[2] = 0x102; // RBBS_NOGRIPPER | RBBS_FIXEDSIZE
    b.info[8] = bar;
    b.info[11] = 24;
    ctx.kernel.controls.get_mut(h).unwrap().rebar.bands.push(b);
    if !layout(ctx, h)? {
        ctx.kernel.controls.get_mut(h).unwrap().rebar = old;
        discard_window_metadata(ctx, &bar)?;
        return ret(0);
    }
    ret(1)
}
fn align(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if !ctx.kernel.gdi.shell_menus.bars.contains_key(&h) {
        return fail(ctx, 1400);
    }
    ctx.kernel.refresh_control_visibility();
    ret(1)
}
fn restore_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (h, i, p) = (ctx.arg_u32(0)?, ctx.arg_u32(1)? as usize, ctx.arg_u32(2)?);
    if !common_controls::accessible(ctx, p, 20, Prot::READ | Prot::WRITE)? {
        return ret(0);
    }
    if ctx.cpu.read_u32_le(p)? != 20 {
        return fail(ctx, 87);
    }
    let Some(b) = ctx
        .kernel
        .controls
        .get(h)
        .and_then(|c| c.rebar.bands.get(i))
    else {
        return fail(ctx, 87);
    };
    let out = [20, b.info[13], b.info[2], (b.rect[2] - b.rect[0]) as u32, 0];
    ctx.cpu.write_mem(
        p,
        &out.into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    ret(1)
}
pub(super) fn message(
    ctx: &mut CallCtx<'_>,
    h: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<Option<u32>, KernelError> {
    if ctx
        .kernel
        .controls
        .get(h)
        .is_none_or(|c| c.class != ControlClass::Rebar)
    {
        return Ok(None);
    }
    let insert = matches!(msg, 0x401 | 0x40a);
    let set = matches!(msg, 0x406 | 0x40b);
    if insert || set {
        let Some((b, _)) = band(ctx, lp, matches!(msg, 0x40a | 0x40b))? else {
            return Ok(Some(0));
        };
        if !valid_child(ctx.kernel, h, b.info[8]) {
            set_thread_error(ctx, 87);
            return Ok(Some(0));
        }
        let old = ctx.kernel.controls.get(h).unwrap().rebar.clone();
        let i = if wp == u32::MAX && insert {
            old.bands.len()
        } else {
            wp as usize
        };
        if (insert && (i > old.bands.len() || old.bands.len() >= 256))
            || (!insert && i >= old.bands.len())
        {
            return Ok(Some(0));
        }
        let r = &mut ctx.kernel.controls.get_mut(h).unwrap().rebar;
        if insert {
            r.bands.insert(i, b);
        } else {
            let target = &mut r.bands[i];
            for (bit, items) in fields() {
                if b.info[1] & bit != 0 {
                    for &field in items {
                        target.info[field] = b.info[field];
                    }
                }
            }
            if b.info[1] & 4 != 0 {
                target.text = b.text;
            }
            target.info[1] |= b.info[1];
        }
        if !layout(ctx, h)? {
            ctx.kernel.controls.get_mut(h).unwrap().rebar = old;
            return Ok(Some(0));
        }
        return Ok(Some(1));
    }
    let value = match msg {
        0x40c => ctx.kernel.controls.get(h).unwrap().rebar.bands.len() as u32,
        0x410 => ctx
            .kernel
            .controls
            .get(h)
            .unwrap()
            .rebar
            .bands
            .iter()
            .position(|b| b.info[13] == wp)
            .map_or(u32::MAX, |i| i as u32),
        0x409 => {
            let Some(b) = ctx
                .kernel
                .controls
                .get(h)
                .unwrap()
                .rebar
                .bands
                .get(wp as usize)
            else {
                return Ok(Some(0));
            };
            let rect = b.rect;
            if !common_controls::accessible(ctx, lp, 16, Prot::WRITE)? {
                return Ok(Some(0));
            }
            ctx.cpu.write_mem(
                lp,
                &rect
                    .into_iter()
                    .flat_map(i32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )?;
            1
        }
        0x405 | 0x41c | 0x41d => {
            if !common_controls::accessible(ctx, lp, 8, Prot::READ)? {
                return Ok(Some(0));
            }
            let n = ctx.cpu.read_u32_le(lp)?;
            if !(56..=76).contains(&n)
                || !n.is_multiple_of(4)
                || !common_controls::accessible(ctx, lp, n, Prot::READ | Prot::WRITE)?
            {
                return Ok(Some(0));
            }
            let mut out = ctx.cpu.read_mem(lp, n)?;
            let mask = u32::from_le_bytes(out[4..8].try_into().unwrap());
            let Some(b) = ctx
                .kernel
                .controls
                .get(h)
                .unwrap()
                .rebar
                .bands
                .get(wp as usize)
                .cloned()
            else {
                return Ok(Some(0));
            };
            if mask & 4 != 0 {
                let p = u32::from_le_bytes(out[20..24].try_into().unwrap());
                let cap = u32::from_le_bytes(out[24..28].try_into().unwrap());
                if !common_controls::text_output(
                    ctx,
                    p,
                    cap,
                    &String::from_utf16_lossy(&b.text),
                    msg == 0x41c,
                )? {
                    return Ok(Some(0));
                }
            }
            for (bit, items) in fields() {
                if mask & bit != 0 && bit != 4 {
                    for &i in items {
                        if i * 4 + 4 <= out.len() {
                            out[i * 4..i * 4 + 4].copy_from_slice(&b.info[i].to_le_bytes());
                        }
                    }
                }
            }
            ctx.cpu.write_mem(lp, &out)?;
            1
        }
        0x402 | 0x423 | 0x41e | 0x41f => {
            let old = ctx.kernel.controls.get(h).unwrap().rebar.clone();
            let r = &mut ctx.kernel.controls.get_mut(h).unwrap().rebar.bands;
            let i = wp as usize;
            if i >= r.len() {
                return Ok(Some(0));
            }
            match msg {
                0x402 => {
                    r.remove(i);
                }
                0x423 => r[i].info[2] = (r[i].info[2] & !8) | if lp == 0 { 8 } else { 0 },
                0x41e => r[i].info[11] = r[i].info[9].max(1),
                _ => r[i].info[11] = 4096,
            };
            if !layout(ctx, h)? {
                ctx.kernel.controls.get_mut(h).unwrap().rebar = old;
                return Ok(Some(0));
            }
            1
        }
        0x41b => ctx.kernel.controls.get(h).unwrap().h.max(0) as u32,
        0x40d => ctx
            .kernel
            .controls
            .get(h)
            .unwrap()
            .rebar
            .bands
            .iter()
            .filter(|b| b.info[2] & 8 == 0)
            .map(|b| b.rect[1])
            .collect::<std::collections::HashSet<_>>()
            .len() as u32,
        WM_SIZE => {
            layout(ctx, h)?;
            0
        }
        _ => {
            if (0x400..=0x440).contains(&msg) {
                set_thread_error(ctx, 50);
                return Ok(Some(0));
            }
            return Ok(None);
        }
    };
    Ok(Some(value))
}
