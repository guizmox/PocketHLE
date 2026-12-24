//! CE property sheets reuse USER dialog creation, pumps and callback ownership.
//! HPROPSHEETPAGE owns a bounded copy, never a borrowed application stack block.
use crate::guest_callbacks::{self, Frame, WINCE};
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{
    property_sheets::{Page, Sheet, MAX_PAGES, MAX_SHEETS},
    DispatchOutcome, KernelError,
};
use pocket_pe::ResourceKey;
const PROC: &str = "__PocketHLE_PropertySheetProc";
const TAB: u32 = 0x3020;
const APPLY: u32 = 0x3021;
const BACK: u32 = 0x3023;
const NEXT: u32 = 0x3024;
const FINISH: u32 = 0x3025;
const MODELESS: u32 = 0x400;
const WIZARD: u32 = 0x20;
const PSN_SETACTIVE: u32 = (-200i32) as u32;
const PSN_KILLACTIVE: u32 = (-201i32) as u32;
const PSN_APPLY: u32 = (-202i32) as u32;
const PSN_RESET: u32 = (-203i32) as u32;
const PSN_WIZBACK: u32 = (-206i32) as u32;
const PSN_WIZNEXT: u32 = (-207i32) as u32;
const PSN_WIZFINISH: u32 = (-208i32) as u32;
const PSN_QUERYCANCEL: u32 = (-209i32) as u32;
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("CreatePropertySheetPageW", create as crate::Handler),
        ("CreatePropertySheetPage", create),
        ("DestroyPropertySheetPage", destroy),
        ("PropertySheetW", property),
        ("PropertySheet", property),
    ] {
        d.register_handler("commctrl.dll", name, handler);
    }
    d.register_handler("coredll.dll", PROC, procedure);
}
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn fail(ctx: &mut CallCtx<'_>, e: u32, v: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, e);
    ret(v)
}
fn u32_at(ctx: &mut CallCtx<'_>, p: u32) -> Result<u32, KernelError> {
    Ok(u32::from_le_bytes(
        ctx.cpu.read_mem(p, 4)?.try_into().unwrap(),
    ))
}
fn allocate(ctx: &mut CallCtx<'_>, n: u32) -> Result<u32, KernelError> {
    match crate::coredll::do_alloc(ctx, n)? {
        DispatchOutcome::ReturnedR0(p) if p != 0 => Ok(p),
        _ => Err(KernelError::Dispatch(
            "Property sheet allocation failed".into(),
        )),
    }
}
fn frame(ctx: &mut CallCtx<'_>) -> Result<Frame, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    Frame::enter(ctx, WINCE, owner)
}
fn text(ctx: &mut CallCtx<'_>, instance: u32, p: u32) -> Result<String, KernelError> {
    if p == 0 {
        return Ok(String::new());
    }
    if p > 65535 {
        return crate::guest_memory::text(ctx, p, 4097)?
            .ok_or_else(|| KernelError::Dispatch("Invalid property sheet title".into()));
    }
    let (entries, base) = ctx.kernel.resource_scope(instance);
    let entry = entries
        .iter()
        .find(|e| e.ty == ResourceKey::Id(6) && e.name == ResourceKey::Id(p / 16 + 1))
        .cloned()
        .ok_or_else(|| KernelError::Dispatch("Property sheet title resource missing".into()))?;
    if entry.size > 65536 {
        return Err(KernelError::Dispatch(
            "Property sheet title resource too large".into(),
        ));
    }
    let bytes = ctx.cpu.read_mem(
        base.checked_add(entry.data_rva)
            .ok_or_else(|| KernelError::Dispatch("Resource address overflow".into()))?,
        entry.size,
    )?;
    let range = crate::coredll::resource_string_span(&bytes, p)
        .ok_or_else(|| KernelError::Dispatch("Invalid string resource".into()))?;
    // CE6 Explorer's sheet caption includes NUL in its counted resource.
    // UI strings end there; carrying it into a template shifts the font data.
    Ok(String::from_utf16_lossy(
        &bytes[range]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|unit| *unit != 0)
            .collect::<Vec<_>>(),
    ))
}
fn descriptor(ctx: &mut CallCtx<'_>, source: u32) -> Result<u32, KernelError> {
    if !crate::guest_memory::access(ctx, source, 40, Prot::READ)? {
        return Err(KernelError::Dispatch(
            "Unreadable property page descriptor".into(),
        ));
    }
    let size = u32_at(ctx, source)?;
    if !(40..=4096).contains(&size) || !crate::guest_memory::access(ctx, source, size, Prot::READ)?
    {
        return Err(KernelError::Dispatch("Invalid property page size".into()));
    }
    if ctx.kernel.property_sheets.pages.len() >= MAX_PAGES * MAX_SHEETS {
        return Err(KernelError::Dispatch("Property page quota exceeded".into()));
    }
    let mut bytes = ctx.cpu.read_mem(source, size)?;
    let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let (flags, instance, template, proc, callback, reference) =
        (word(4), word(8), word(12), word(24), word(32), word(36));
    if flags & !0xeff != 0
        || proc == 0
        || !crate::guest_memory::access(ctx, proc & !1, 2, Prot::EXEC)?
    {
        return Err(KernelError::Dispatch(
            "Invalid property page flags or procedure".into(),
        ));
    }
    let mut title = if flags & 8 != 0 {
        text(ctx, instance, word(20))?
    } else {
        String::new()
    };
    let name = if flags & 1 == 0 && template > 65535 {
        Some(text(ctx, instance, template)?)
    } else {
        None
    };
    if flags & 0x80 != 0
        && (callback == 0 || !crate::guest_memory::access(ctx, callback & !1, 2, Prot::EXEC)?)
    {
        return Err(KernelError::Dispatch(
            "Invalid property page callback".into(),
        ));
    }
    let reference = if flags & 0x40 != 0 {
        if !crate::guest_memory::access(ctx, reference, 4, Prot::READ | Prot::WRITE)? {
            return Err(KernelError::Dispatch(
                "Invalid property page reference".into(),
            ));
        }
        reference
    } else {
        0
    };
    if name.as_ref().is_some_and(String::is_empty) {
        return Err(KernelError::Dispatch(
            "Empty property page resource name".into(),
        ));
    }
    let next_reference = if reference != 0 {
        Some(
            u32_at(ctx, reference)?
                .checked_add(1)
                .ok_or_else(|| KernelError::Dispatch("Property page reference overflow".into()))?,
        )
    } else {
        None
    };
    let mut extra = Vec::new();
    for (offset, value) in [(20, title.as_str()), (12, name.as_deref().unwrap_or(""))] {
        if (offset == 20 && flags & 8 != 0) || (offset == 12 && name.is_some()) {
            let p = size + extra.len() as u32;
            bytes[offset..offset + 4].copy_from_slice(&p.to_le_bytes());
            extra.extend(
                value
                    .encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes),
            );
        }
    }
    let total = size + extra.len() as u32;
    let p = allocate(ctx, total)?;
    for offset in [20usize, 12] {
        let relative = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        if relative >= size && (offset == 20 && flags & 8 != 0 || offset == 12 && name.is_some()) {
            bytes[offset..offset + 4].copy_from_slice(&(p + relative).to_le_bytes());
        }
    }
    bytes.extend(extra);
    if let Err(e) = ctx.cpu.write_mem(p, &bytes) {
        ctx.kernel.heap.free(p);
        return Err(e.into());
    }
    let template = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    if let Some(n) = next_reference {
        if let Err(e) = ctx.cpu.write_mem(reference, &n.to_le_bytes()) {
            ctx.kernel.heap.free(p);
            return Err(e.into());
        }
    }
    let page = Page {
        bytes: total,
        instance,
        template,
        flags,
        procedure: proc,
        callback,
        reference,
        title: String::new(),
        sheet: None,
        hwnd: 0,
        dirty: false,
    };
    if flags & 8 == 0 {
        if let Ok(template) = page_template(ctx, &page) {
            if let Some(t) = crate::coredll::read_dialog_template(ctx, template) {
                title = t.title;
            }
        }
    }
    ctx.kernel
        .property_sheets
        .pages
        .insert(p, Page { title, ..page });
    Ok(p)
}
fn free_page(ctx: &mut CallCtx<'_>, p: u32) -> Result<(), KernelError> {
    if let Some(page) = ctx.kernel.property_sheets.pages.remove(&p) {
        let result = (|| {
            if page.reference != 0 {
                let n = u32_at(ctx, page.reference)?;
                ctx.cpu
                    .write_mem(page.reference, &n.saturating_sub(1).to_le_bytes())?;
            }
            Ok::<_, KernelError>(())
        })();
        ctx.kernel.heap.free(p);
        result?;
    }
    Ok(())
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    // Descriptor callbacks run at actual window creation, not when a handle is
    // merely allocated. The copied descriptor is stable until page release.
    match descriptor(ctx, p) {
        Ok(p) => ret(p),
        Err(e @ KernelError::Cpu(_)) => Err(e),
        Err(e) => {
            log::debug!("CreatePropertySheetPage: {e}");
            fail(ctx, 87, 0)
        }
    }
}
fn destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = frame(ctx)?;
    let p = f.arg(ctx, 0)?;
    let Some(page) = ctx.kernel.property_sheets.pages.get(&p).cloned() else {
        return f.finish(ctx, 0);
    };
    if page.sheet.is_some() {
        return f.finish(ctx, 0);
    }
    if f.fresh && page.flags & 0x80 != 0 {
        return f.call_args(ctx, 1, page.callback, &[0, 1, p]);
    }
    free_page(ctx, p)?;
    f.finish(ctx, 1)
}
#[cfg(test)]
fn wide(out: &mut Vec<u8>, s: &str) {
    out.extend(s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes));
}
fn template(
    ctx: &mut CallCtx<'_>,
    caption: &str,
    flags: u32,
    pages: &[u32],
) -> Result<Vec<u8>, KernelError> {
    use crate::dlgtemplate::{DialogItem, DialogTemplate, ItemClass};
    let wizard = flags & WIZARD != 0;
    let help = flags & 0x200 != 0
        || pages
            .iter()
            .any(|id| ctx.kernel.property_sheets.pages[id].flags & 0x20 != 0);
    let mut root = DialogTemplate {
        style: 0x90c80840, // DS_CENTER also applies to modeless property sheets.
        ex_style: 0,
        x: 0,
        y: 0,
        cx: 254,
        cy: 182,
        title: caption.into(),
        items: Vec::new(),
        font: Some((8, "Tahoma".into())),
        font_weight: 400,
        font_italic: false,
    };
    let (_, units) = crate::coredll::dialog_units(ctx, &root);
    let mut pixels = (240, 160);
    for id in pages {
        let page = ctx.kernel.property_sheets.pages[id].clone();
        let source = page_template(ctx, &page)?;
        let resource = crate::coredll::read_dialog_template(ctx, source)
            .ok_or_else(|| KernelError::Dispatch("Invalid property page dialog template".into()))?;
        let (_, dlu) = crate::coredll::dialog_units(ctx, &resource);
        let (_, _, w, h) = dlu.to_px(0, 0, i32::from(resource.cx), i32::from(resource.cy));
        pixels.0 = pixels.0.max(w);
        pixels.1 = pixels.1.max(h);
    }
    let max_w =
        (((ctx.kernel.framebuffer.width as i32 - 16).max(120)) * 4 / units.base_x.max(1)).max(120);
    let max_h =
        (((ctx.kernel.framebuffer.height as i32 - 48).max(120)) * 8 / units.base_y.max(1)).max(110);
    root.cx = ((pixels.0 + 24) * 4 / units.base_x.max(1))
        .clamp(120, max_w)
        .min(2048) as i16;
    root.cy = ((pixels.1 + 108) * 8 / units.base_y.max(1))
        .clamp(110, max_h)
        .min(2048) as i16;
    let mut controls = if wizard {
        vec![(BACK, "< Back"), (NEXT, "Next >"), (2, "Cancel")]
    } else {
        let mut b = vec![(1, "OK"), (2, "Cancel")];
        if flags & 0x80 == 0 {
            b.push((APPLY, "Apply"));
        }
        if help {
            b.push((9, "Help"));
        }
        b
    };
    let count = controls.len() as i16;
    root.items.push(DialogItem {
        style: 0x50010000,
        ex_style: 0,
        x: 6,
        y: 6,
        cx: root.cx - 12,
        cy: root.cy - 36,
        id: TAB as u16,
        class: ItemClass::Named("SysTabControl32".into()),
        title: String::new(),
        title_resource: None,
        creation_data: Vec::new(),
    });
    if wizard {
        controls.push((FINISH, "Finish"));
    }
    for (index, (id, title)) in controls.into_iter().enumerate() {
        let pos = if id == FINISH { 1 } else { index as i16 };
        root.items.push(DialogItem {
            style: 0x50010000,
            ex_style: 0,
            x: root.cx - 6 - count * 56 + pos * 56,
            y: root.cy - 22,
            cx: 52,
            cy: 15,
            id: id as u16,
            class: ItemClass::Ordinal(0x80),
            title: title.into(),
            title_resource: None,
            creation_data: Vec::new(),
        });
    }
    crate::dlgtemplate::encode(&root)
        .ok_or_else(|| KernelError::Dispatch("Property sheet template encoding failed".into()))
}
fn prepare(ctx: &mut CallCtx<'_>, f: &Frame) -> Result<(u32, u32), KernelError> {
    let mut created = Vec::new();
    let mut allocated = None;
    let result = (|| {
        let source = f.arg(ctx, 0)?;
        if !crate::guest_memory::access(ctx, source, 40, Prot::READ)? {
            return Err(KernelError::Dispatch(
                "Invalid property sheet header or page array".into(),
            ));
        }
        let raw = ctx.cpu.read_mem(source, 40)?;
        let word = |i: usize| u32::from_le_bytes(raw[i..i + 4].try_into().unwrap());
        let (size, flags, parent, instance, caption, n, start, records, callback) = (
            word(0),
            word(4),
            word(8),
            word(12),
            word(20),
            word(24),
            word(28),
            word(32),
            word(36),
        );
        if !(40..=64).contains(&size)
            || n == 0
            || n as usize > MAX_PAGES
            || ctx.kernel.property_sheets.sheets.len() >= MAX_SHEETS
            || flags & 0x1e000 != 0
        {
            return Err(KernelError::Dispatch(
                "Invalid property sheet header or page array".into(),
            ));
        }
        if !crate::guest_memory::access(ctx, source, size, Prot::READ)?
            || (flags & 0x100 != 0
                && callback != 0
                && !crate::guest_memory::access(ctx, callback & !1, 2, Prot::EXEC)?)
        {
            return Err(KernelError::Dispatch(
                "Invalid property sheet callback or header extent".into(),
            ));
        }
        let mut pages = Vec::new();
        let mut at = records;
        for _ in 0..n {
            let id = if flags & 8 != 0 {
                let len = u32_at(ctx, at)?;
                let id = descriptor(ctx, at)?;
                created.push(id);
                at = at
                    .checked_add(len)
                    .ok_or_else(|| KernelError::Dispatch("Property page array overflow".into()))?;
                id
            } else {
                if !crate::guest_memory::access(ctx, at, 4, Prot::READ)? {
                    return Err(KernelError::Dispatch(
                        "Invalid property sheet header or page array".into(),
                    ));
                }
                let id = u32_at(ctx, at)?;
                at = at
                    .checked_add(4)
                    .ok_or_else(|| KernelError::Dispatch("Page array overflow".into()))?;
                id
            };
            if pages.contains(&id)
                || ctx
                    .kernel
                    .property_sheets
                    .pages
                    .get(&id)
                    .is_none_or(|p| p.sheet.is_some())
            {
                return Err(KernelError::Dispatch(
                    "Invalid property sheet header or page array".into(),
                ));
            }
            pages.push(id);
        }
        let caption = text(ctx, instance, caption)?;
        let caption = if flags & 1 != 0 {
            format!("Properties for {caption}")
        } else {
            caption
        };
        let bytes = template(ctx, &caption, flags, &pages)?;
        let storage = allocate(ctx, bytes.len() as u32)?;
        allocated = Some(storage);
        ctx.cpu.write_mem(storage, &bytes)?;
        let mut selected = (start as usize).min(pages.len() - 1);
        if flags & 0x40 != 0 {
            let name = text(ctx, instance, start)?;
            selected = pages
                .iter()
                .position(|p| ctx.kernel.property_sheets.pages[p].title == name)
                .unwrap_or(0);
        }
        let sheet = Sheet {
            storage,
            bytes: bytes.len() as u32,
            thread: ctx.kernel.current_thread,
            hwnd: 0,
            parent,
            flags,
            pages: pages.clone(),
            selected,
            tab: 0,
            callback: if flags & 0x100 != 0 { callback } else { 0 },
            caption,
            result: None,
            wizard_buttons: if selected == 0 { 2 } else { 3 },
        };
        // Save continuation data before publishing ownership. Nothing fallible
        // remains between publication and returning the prepared sheet.
        f.set(ctx, 0, storage)?;
        f.set(
            ctx,
            1,
            u32::from(
                flags & MODELESS == 0
                    && parent != 0
                    && crate::window_enable::locally_enabled(ctx.kernel, parent),
            ),
        )?;
        for p in pages {
            ctx.kernel.property_sheets.pages.get_mut(&p).unwrap().sheet = Some(storage);
        }
        ctx.kernel.property_sheets.sheets.insert(storage, sheet);
        Ok((storage, if flags & 0x100 != 0 { callback } else { 0 }))
    })();
    if result.is_err() {
        if let Some(storage) = allocated {
            ctx.kernel.heap.free(storage);
        }
        // Roll back every descriptor, even if a damaged reference counter
        // itself cannot be read. Explicit caller-owned handles stay untouched.
        for id in created {
            let _ = free_page(ctx, id);
        }
    }
    result
}
fn property(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = frame(ctx)?;
    if f.fresh {
        let (storage, callback) = match prepare(ctx, &f) {
            Ok(value) => value,
            Err(e) => {
                f.finish(ctx, u32::MAX)?;
                return match e {
                    KernelError::Cpu(_) | KernelError::SharedState(_) => Err(e),
                    _ => {
                        log::debug!("PropertySheet: {e}");
                        fail(ctx, 87, u32::MAX)
                    }
                };
            }
        };
        if callback != 0 {
            return f.call_args(ctx, 1, callback, &[0, 2, storage]);
        }
    }
    let token = f.get(ctx, 0)?;
    let Some(s) = ctx.kernel.property_sheets.sheets.get(&token).cloned() else {
        return f.finish(ctx, u32::MAX);
    };
    let phase = f.phase(ctx)?;
    if phase <= 1 && f.get(ctx, 1)? != 0 {
        return f.call_service(ctx, 2, "EnableWindow", &[s.parent, 0]);
    }
    if phase <= 2 {
        let proc = guest_callbacks::service(ctx, PROC)?;
        return f.call_service(
            ctx,
            3,
            if s.flags & MODELESS != 0 {
                "CreateDialogIndirectParamW"
            } else {
                "DialogBoxIndirectParamW"
            },
            &[0, s.storage, s.parent, proc, token],
        );
    }
    if phase == 3 {
        let returned = ctx.cpu.read_reg(ArmReg::R0)?;
        f.set(ctx, 2, returned)?;
        if s.flags & MODELESS == 0 && f.get(ctx, 1)? != 0 {
            return f.call_service(ctx, 4, "EnableWindow", &[s.parent, 1]);
        }
    }
    let result = f.get(ctx, 2)?;
    if s.flags & MODELESS == 0 || result == 0 || result == u32::MAX {
        ctx.kernel
            .property_sheets
            .discard(&mut ctx.kernel.heap, token);
    }
    f.finish(ctx, result)
}
// All page notifications use the ordinary dialog-procedure dispatcher. The
// NMHDR scratch block belongs to the callback frame and survives checkpoints.
fn notify(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    phase: u32,
    page: u32,
    code: u32,
    param: u32,
) -> Result<DispatchOutcome, KernelError> {
    let scratch = if f.get(ctx, 20)? == 0 {
        let p = allocate(ctx, 16)?;
        f.own(ctx, p)?;
        f.set(ctx, 20, p)?;
        p
    } else {
        f.get(ctx, 20)?
    };
    let hwnd = ctx
        .kernel
        .property_sheets
        .pages
        .get(&page)
        .map_or(0, |p| p.hwnd);
    if hwnd == 0 {
        return Err(KernelError::Dispatch("Property page has no dialog".into()));
    }
    ctx.kernel.window_extra.insert((hwnd, 0), 0);
    let bytes = [hwnd, 0, code, param]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    ctx.cpu.write_mem(scratch, &bytes)?;
    f.set(ctx, 8, page)?;
    f.call_service(ctx, phase, "SendMessageW", &[hwnd, 0x4e, 0, scratch])
}
fn notification_result(ctx: &mut CallCtx<'_>, f: &Frame) -> Result<u32, KernelError> {
    let p = f.get(ctx, 8)?;
    let h = ctx
        .kernel
        .property_sheets
        .pages
        .get(&p)
        .map_or(0, |p| p.hwnd);
    Ok(ctx.kernel.window_extra.get(&(h, 0)).copied().unwrap_or(0))
}
fn finish_proc(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    value: u32,
) -> Result<DispatchOutcome, KernelError> {
    let hwnd = f.arg(ctx, 0)?;
    if crate::coredll::window_exists(ctx.kernel, hwnd) {
        ctx.kernel.window_extra.insert((hwnd, 0), value);
    }
    f.finish(ctx, 1)
}
fn page_template(ctx: &mut CallCtx<'_>, p: &Page) -> Result<u32, KernelError> {
    if p.flags & 1 != 0 {
        return Ok(p.template);
    }
    let name = if p.template <= 65535 {
        ResourceKey::Id(p.template)
    } else {
        ResourceKey::Name(text(ctx, p.instance, p.template)?)
    };
    let (resources, base) = ctx.kernel.resource_scope(p.instance);
    let r = resources
        .iter()
        .find(|r| r.ty == ResourceKey::Id(5) && r.name == name)
        .ok_or_else(|| KernelError::Dispatch("Property page dialog resource missing".into()))?;
    base.checked_add(r.data_rva)
        .ok_or_else(|| KernelError::Dispatch("Property page dialog resource overflow".into()))
}
fn active(ctx: &CallCtx<'_>, token: u32) -> Option<u32> {
    let s = ctx.kernel.property_sheets.sheets.get(&token)?;
    s.pages.get(s.selected).copied()
}
fn show_active(ctx: &mut CallCtx<'_>, token: u32) -> Result<(), KernelError> {
    let Some(s) = ctx.kernel.property_sheets.sheets.get(&token).cloned() else {
        return Ok(());
    };
    for (i, p) in s.pages.iter().enumerate() {
        let hwnd = ctx.kernel.property_sheets.pages[p].hwnd;
        if hwnd != 0 {
            ctx.kernel.window_visibility.insert(hwnd, i == s.selected);
            if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
                panel.visible = i == s.selected;
            }
        }
    }
    if let Some(tab) = ctx.kernel.controls.get_mut(s.tab) {
        tab.visible = s.flags & WIZARD == 0;
        tab.tab.selected = Some(s.selected);
        tab.tab.focus = Some(s.selected);
    }
    for h in ctx.kernel.controls.children_of(s.hwnd) {
        if let Some(c) = ctx.kernel.controls.get_mut(h) {
            match c.id {
                APPLY => {
                    c.enabled = s.pages.iter().any(|id| {
                        ctx.kernel
                            .property_sheets
                            .pages
                            .get(id)
                            .is_some_and(|p| p.dirty)
                    })
                }
                BACK => c.enabled = s.wizard_buttons & 1 != 0,
                NEXT => {
                    c.visible = s.wizard_buttons & 4 == 0;
                    c.enabled = s.wizard_buttons & 2 != 0;
                }
                FINISH => {
                    c.visible = s.wizard_buttons & 4 != 0;
                    c.enabled = s.wizard_buttons & 8 == 0;
                }
                _ => {}
            }
        }
    }
    crate::coredll::repaint_controls(ctx);
    ctx.kernel.framebuffer.mark_dirty();
    Ok(())
}
fn begin_active(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    token: u32,
) -> Result<DispatchOutcome, KernelError> {
    let id = active(ctx, token)
        .ok_or_else(|| KernelError::Dispatch("Property sheet has no active page".into()))?;
    let p = ctx.kernel.property_sheets.pages[&id].clone();
    if p.hwnd == 0 {
        f.set(ctx, 8, id)?;
        if p.flags & 0x80 != 0 {
            return f.call_args(ctx, 12, p.callback, &[0, 2, id]);
        }
        return create_dialog(ctx, f, token, id);
    }
    show_active(ctx, token)?;
    notify(ctx, f, 14, id, PSN_SETACTIVE, 0)
}
fn create_dialog(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    token: u32,
    id: u32,
) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.kernel.property_sheets.pages[&id].clone();
    let template = page_template(ctx, &p)?;
    f.set(ctx, 8, id)?;
    let hwnd = ctx.kernel.property_sheets.sheets[&token].hwnd;
    f.call_service(
        ctx,
        13,
        "CreateDialogIndirectParamW",
        &[p.instance, template, hwnd, p.procedure, id],
    )
}
fn next_action(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
) -> Result<DispatchOutcome, KernelError> {
    let action = f.get(ctx, 3)?;
    match action {
        1 => {
            let i = f.get(ctx, 4)? as usize;
            let s = ctx
                .kernel
                .property_sheets
                .sheets
                .get_mut(&token)
                .ok_or_else(|| {
                    KernelError::Dispatch("Property sheet destroyed in callback".into())
                })?;
            if i < s.pages.len() {
                s.selected = i;
            }
            begin_active(ctx, &f, token)
        }
        2..=4 => {
            let s = ctx.kernel.property_sheets.sheets[&token].clone();
            let first = f.get(ctx, 5)? as usize;
            for i in first..s.pages.len() {
                let p = s.pages[i];
                f.set(ctx, 5, (i + 1) as u32)?;
                if ctx.kernel.property_sheets.pages[&p].hwnd != 0 {
                    return notify(
                        ctx,
                        &f,
                        21,
                        p,
                        if action == 4 { PSN_RESET } else { PSN_APPLY },
                        u32::from(action == 2),
                    );
                }
            }
            if action == 3 {
                for id in &s.pages {
                    if let Some(p) = ctx.kernel.property_sheets.pages.get_mut(id) {
                        p.dirty = false;
                    }
                }
                show_active(ctx, token)?;
                return finish_proc(ctx, f, 1);
            }
            close(ctx, f, token, if action == 2 { 1 } else { 2 })
        }
        _ => finish_proc(ctx, f, 0),
    }
}
fn close(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    let s = ctx
        .kernel
        .property_sheets
        .sheets
        .get_mut(&token)
        .ok_or_else(|| KernelError::Dispatch("Missing property sheet".into()))?;
    s.result = Some(result);
    let hwnd = s.hwnd;
    if s.flags & MODELESS != 0 {
        show_active(ctx, token)?;
        return finish_proc(ctx, f, 0);
    }
    f.call_service(ctx, 29, "DestroyWindow", &[hwnd])
}
fn release_next(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
) -> Result<DispatchOutcome, KernelError> {
    let Some(s) = ctx.kernel.property_sheets.sheets.get(&token).cloned() else {
        return finish_proc(ctx, f, 0);
    };
    let first = f.get(ctx, 5)? as usize;
    for i in first..s.pages.len() {
        let id = s.pages[i];
        f.set(ctx, 5, (i + 1) as u32)?;
        if let Some(p) = ctx.kernel.property_sheets.pages.get(&id).cloned() {
            if p.flags & 0x80 != 0 {
                f.set(ctx, 8, id)?;
                return f.call_args(ctx, 41, p.callback, &[0, 1, id]);
            }
            free_page(ctx, id)?;
        }
    }
    // Modeless sheets own their root allocation after PropertySheet returns.
    // Modal roots keep it until their caller has restored the owner window.
    if s.flags & MODELESS != 0 {
        ctx.kernel
            .property_sheets
            .discard(&mut ctx.kernel.heap, token);
    }
    finish_proc(ctx, f, 0)
}
fn procedure(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = frame(ctx)?;
    let hwnd = f.arg(ctx, 0)?;
    let msg = f.arg(ctx, 1)?;
    let wp = f.arg(ctx, 2)?;
    let lp = f.arg(ctx, 3)?;
    let token = if !f.fresh {
        f.get(ctx, 0)?
    } else if msg == 0x110 {
        lp
    } else {
        ctx.kernel.property_sheets.window(hwnd).unwrap_or(0)
    };
    if f.fresh {
        f.set(ctx, 0, token)?;
    }
    if token == 0 || !ctx.kernel.property_sheets.sheets.contains_key(&token) {
        return f.finish(ctx, 0);
    }
    let phase = f.phase(ctx)?;
    if !f.fresh {
        return resume_procedure(ctx, f, token, hwnd, phase);
    }
    f.set(
        ctx,
        6,
        ctx.kernel.property_sheets.sheets[&token].selected as u32,
    )?;
    if msg == 0x110 {
        return initialize_sheet(ctx, f, token, hwnd);
    }
    if msg == 2 {
        ctx.kernel
            .property_sheets
            .sheets
            .get_mut(&token)
            .unwrap()
            .result
            .get_or_insert(2);
        f.set(ctx, 5, 0)?;
        return release_next(ctx, f, token);
    }
    if ctx.kernel.property_sheets.sheets[&token].result.is_some() && !matches!(msg, 0x474 | 0x476) {
        return f.finish(ctx, 0);
    }
    sheet_message(ctx, f, token, hwnd, msg, wp, lp)
}

fn resume_procedure(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
    hwnd: u32,
    phase: u32,
) -> Result<DispatchOutcome, KernelError> {
    match phase {
        10 => begin_active(ctx, &f, token),
        11 => {
            if notification_result(ctx, &f)? != 0 {
                finish_proc(ctx, f, 1)
            } else {
                next_action(ctx, f, token)
            }
        }
        12 => {
            if ctx.cpu.read_reg(ArmReg::R0)? == 0 {
                // A veto must terminate the opening transaction rather than
                // strand an empty modal window and its disabled owner.
                return close(ctx, f, token, u32::MAX);
            }
            let id = f.get(ctx, 8)?;
            create_dialog(ctx, &f, token, id)
        }
        13 => {
            let page_hwnd = ctx.cpu.read_reg(ArmReg::R0)?;
            if page_hwnd == 0 {
                return Err(KernelError::Dispatch(
                    "Property page creation failed".into(),
                ));
            }
            let id = f.get(ctx, 8)?;
            ctx.kernel
                .property_sheets
                .pages
                .get_mut(&id)
                .ok_or_else(|| {
                    KernelError::Dispatch("Property page destroyed during initialization".into())
                })?
                .hwnd = page_hwnd;
            let root = ctx
                .kernel
                .controls
                .panel(hwnd)
                .cloned()
                .ok_or_else(|| KernelError::Dispatch("Property sheet panel missing".into()))?;
            ctx.kernel
                .window_styles
                .entry(page_hwnd)
                .and_modify(|s| s.0 = (s.0 & !0x80c00000) | 0x50000400);
            let origin = if ctx.kernel.embedded_dialog_parent(page_hwnd).is_some() {
                root.client_origin()
            } else {
                (0, 0)
            };
            let bounds = if let Some(p) = ctx.kernel.controls.panel_mut(page_hwnd) {
                p.caption = None;
                p.caption_height = Some(0);
                p.x = root.x.saturating_add(12).saturating_sub(origin.0);
                p.y = root.y.saturating_add(48).saturating_sub(origin.1);
                p.w = (root.w - 24).max(1);
                p.h = (root.h - 108).max(1);
                Some((p.x, p.y, p.w, p.h))
            } else {
                None
            };
            if let Some(bounds) = bounds {
                ctx.kernel.window_rects.insert(page_hwnd, bounds);
            }
            show_active(ctx, token)?;
            notify(ctx, &f, 14, id, PSN_SETACTIVE, 0)
        }
        14 => {
            if notification_result(ctx, &f)? == u32::MAX {
                let old = f.get(ctx, 6)? as usize;
                let s = ctx.kernel.property_sheets.sheets.get_mut(&token).unwrap();
                if old < s.pages.len() {
                    s.selected = old;
                }
                show_active(ctx, token)?;
            }
            finish_proc(ctx, f, 0)
        }
        20 => {
            if notification_result(ctx, &f)? != 0 {
                finish_proc(ctx, f, 1)
            } else {
                f.set(ctx, 3, 4)?;
                f.set(ctx, 5, 0)?;
                next_action(ctx, f, token)
            }
        }
        21 => {
            let result = notification_result(ctx, &f)?;
            if f.get(ctx, 3)? != 4 && result != 0 {
                if result == 1 {
                    let index = f.get(ctx, 5)?.saturating_sub(1) as usize;
                    ctx.kernel
                        .property_sheets
                        .sheets
                        .get_mut(&token)
                        .unwrap()
                        .selected = index;
                    show_active(ctx, token)?;
                }
                finish_proc(ctx, f, 0)
            } else {
                next_action(ctx, f, token)
            }
        }
        22 => {
            let value = notification_result(ctx, &f)?;
            if value == u32::MAX {
                return finish_proc(ctx, f, 0);
            }
            if f.get(ctx, 3)? == 2 {
                if value != 0 {
                    return finish_proc(ctx, f, 0);
                }
                return close(ctx, f, token, 1);
            }
            let s = ctx.kernel.property_sheets.sheets[&token].clone();
            let target = if value == 0 {
                f.get(ctx, 4)? as usize
            } else {
                s.pages
                    .iter()
                    .position(|id| ctx.kernel.property_sheets.pages[id].template == value)
                    .unwrap_or(s.selected)
            };
            f.set(ctx, 3, 1)?;
            f.set(ctx, 4, target as u32)?;
            next_action(ctx, f, token)
        }
        29 => {
            let result = ctx.kernel.property_sheets.sheets[&token]
                .result
                .unwrap_or(2);
            f.call_service(ctx, 30, "EndDialog", &[hwnd, result])
        }
        30 => finish_proc(ctx, f, 0),
        50 => {
            let result = ctx.cpu.read_reg(ArmReg::R0)?;
            finish_proc(ctx, f, result)
        }
        41 => {
            let id = f.get(ctx, 8)?;
            free_page(ctx, id)?;
            release_next(ctx, f, token)
        }
        _ => Err(KernelError::Dispatch(
            "Invalid property sheet continuation".into(),
        )),
    }
}

fn initialize_sheet(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    let callback = {
        let s = ctx.kernel.property_sheets.sheets.get_mut(&token).unwrap();
        s.hwnd = hwnd;
        s.callback
    };
    let tab = ctx.kernel.controls.by_id(hwnd, TAB).map_or(0, |c| c.hwnd);
    ctx.kernel
        .property_sheets
        .sheets
        .get_mut(&token)
        .unwrap()
        .tab = tab;
    let titles = ctx.kernel.property_sheets.sheets[&token]
        .pages
        .iter()
        .map(|id| ctx.kernel.property_sheets.pages[id].title.clone())
        .collect::<Vec<_>>();
    if let Some(c) = ctx.kernel.controls.get_mut(tab) {
        c.tab.items = titles
            .into_iter()
            .enumerate()
            .map(|(i, title)| pocket_kernel::controls::TabItem {
                text: if title.is_empty() {
                    format!("Page {}", i + 1)
                } else {
                    title
                },
                image: -1,
                ..Default::default()
            })
            .collect();
    }
    if callback != 0 {
        return f.call_args(ctx, 10, callback, &[hwnd, 1, 0]);
    }
    begin_active(ctx, &f, token)
}

// PSM_PRESSBUTTON uses zero-based button indices, WM_COMMAND uses IDs.
fn sheet_command(msg: u32, wp: u32) -> u32 {
    if msg == 0x471 {
        match wp {
            0 => BACK,
            1 => NEXT,
            2 => FINISH,
            3 => 1,
            4 => APPLY,
            5 => 2,
            6 => 9,
            _ => 0,
        }
    } else {
        wp & 0xffff
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;
    #[test]
    fn command_ids_and_button_indices_use_distinct_encodings() {
        for (i, id) in [BACK, NEXT, FINISH, 1, APPLY, 2, 9, 0]
            .into_iter()
            .enumerate()
        {
            assert_eq!(sheet_command(0x471, i as u32), id);
            assert_eq!(sheet_command(0x111, 0xabcd_0000 | id), id);
        }
    }
}

fn sheet_message(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    token: u32,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
) -> Result<DispatchOutcome, KernelError> {
    let current = active(ctx, token).unwrap_or(0);
    let selected = ctx.kernel.property_sheets.sheets[&token].selected;
    let mut action = None;
    if msg == 0x4e && lp != 0 {
        let from = u32_at(ctx, lp)?;
        let code = u32_at(ctx, lp + 8)?;
        if from == ctx.kernel.property_sheets.sheets[&token].tab {
            if code == (-552i32) as u32 {
                // TCN_SELCHANGING
                return notify(ctx, &f, 11, current, PSN_KILLACTIVE, 0);
            }
            if code == (-551i32) as u32 {
                // TCN_SELCHANGE
                let tab = ctx.kernel.property_sheets.sheets[&token].tab;
                let i = ctx
                    .kernel
                    .controls
                    .get(tab)
                    .and_then(|c| c.tab.selected)
                    .unwrap_or(selected);
                // The tab has already accepted the changing notification.
                // Activate its new page without asking the old page twice.
                f.set(ctx, 3, 1)?;
                f.set(ctx, 4, i as u32)?;
                return next_action(ctx, f, token);
            }
        }
    }
    if msg == 0x111 || msg == 0x471 {
        let id = sheet_command(msg, wp);
        match id {
            1 => action = Some((2, 0)),
            APPLY => action = Some((3, 0)),
            2 => {
                return notify(ctx, &f, 20, current, PSN_QUERYCANCEL, 0);
            }
            BACK | NEXT => {
                let n = ctx.kernel.property_sheets.sheets[&token].pages.len();
                let target = if id == BACK {
                    selected.saturating_sub(1)
                } else {
                    (selected + 1).min(n - 1)
                };
                f.set(ctx, 3, 1)?;
                f.set(ctx, 4, target as u32)?;
                return notify(
                    ctx,
                    &f,
                    22,
                    current,
                    if id == BACK { PSN_WIZBACK } else { PSN_WIZNEXT },
                    0,
                );
            }
            FINISH => {
                f.set(ctx, 3, 2)?;
                return notify(ctx, &f, 22, current, PSN_WIZFINISH, 0);
            }
            9 => return notify(ctx, &f, 14, current, (-205i32) as u32, 0),
            _ => {}
        }
    }
    match msg {
        0x10 => return notify(ctx, &f, 20, current, PSN_QUERYCANCEL, 0),
        0x465 => {
            let s = ctx.kernel.property_sheets.sheets[&token].clone();
            let i = if lp != 0 {
                s.pages.iter().position(|&p| p == lp).unwrap_or(usize::MAX)
            } else {
                wp as usize
            };
            if i < s.pages.len() {
                action = Some((1, i as u32));
            }
        }
        0x468 | 0x46d => {
            for p in ctx.kernel.property_sheets.pages.values_mut() {
                if p.sheet == Some(token) && p.hwnd == wp {
                    p.dirty = msg == 0x468;
                }
            }
            show_active(ctx, token)?;
            return finish_proc(ctx, f, 0);
        }
        0x46e => action = Some((3, 0)),
        0x470 => {
            ctx.kernel
                .property_sheets
                .sheets
                .get_mut(&token)
                .unwrap()
                .wizard_buttons = lp;
            show_active(ctx, token)?;
            return finish_proc(ctx, f, 0);
        }
        0x474 => {
            let tab = ctx.kernel.property_sheets.sheets[&token].tab;
            return finish_proc(ctx, f, tab);
        }
        0x475 => return f.call_service(ctx, 50, "IsDialogMessageW", &[hwnd, lp]),
        0x476 => {
            let s = &ctx.kernel.property_sheets.sheets[&token];
            let h = if s.result.is_some() {
                0
            } else {
                ctx.kernel.property_sheets.pages[&current].hwnd
            };
            return finish_proc(ctx, f, h);
        }
        0x478 => {
            let caption = text(ctx, 0, lp)?;
            if let Some(p) = ctx.kernel.controls.panel_mut(hwnd) {
                p.caption = Some(caption.clone());
            }
            ctx.kernel.window_titles.insert(hwnd, caption);
            crate::coredll::repaint_controls(ctx);
            return finish_proc(ctx, f, 0);
        }
        _ => {}
    }
    if let Some((action, target)) = action {
        f.set(ctx, 3, action)?;
        f.set(ctx, 4, target)?;
        f.set(ctx, 5, 0)?;
        if action != 4 && current != 0 && ctx.kernel.property_sheets.pages[&current].hwnd != 0 {
            return notify(ctx, &f, 11, current, PSN_KILLACTIVE, 0);
        }
        return next_action(ctx, f, token);
    }
    f.finish(ctx, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mfc::tests::{drive_with, framework_setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::Thunk;
    fn entry(name: &str) -> Thunk {
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "commctrl.dll".into(),
            binding: pocket_pe::ImportBinding::Name(name.into()),
            friendly_name: None,
        }
    }
    fn put(cpu: &mut dyn Cpu, p: u32, words: &[u32]) {
        cpu.write_mem(
            p,
            &words
                .iter()
                .flat_map(|x| x.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }
    fn page(cpu: &mut dyn Cpu, p: u32, reference: u32) {
        let mut b = Vec::new();
        b.extend(0x50000400u32.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        for x in [0u16, 0, 0, 150, 90] {
            b.extend(x.to_le_bytes());
        }
        b.extend([0u8; 4]);
        wide(&mut b, "Native page");
        cpu.write_mem(0x1400, &b).unwrap();
        put(
            cpu,
            p,
            &[40, 0xc1, 0, 0x1400, 0, 0, 0x6100, 0x55, 0x6200, reference],
        );
    }
    #[test]
    fn owned_page_copies_survive_source_mutation_and_release_reference_and_callback_storage() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        page(&mut cpu, 0x1200, 0x1300);
        put(&mut cpu, 0x1300, &[5]);
        // Empty titles also own their terminator; retaining the application's
        // stack pointer would only appear safe until that stack is reused.
        put(&mut cpu, 0x1204, &[0xc9]);
        put(&mut cpu, 0x1214, &[0x50001000]);
        cpu.write_mem(0x50001000, &[0, 0]).unwrap();
        let before = k.heap.free_bytes();
        cpu.write_arg(0, 0x1200).unwrap();
        let id = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("CreatePropertySheetPageW"),
            256,
            |_, _, _, _| panic!("Handle creation must not create a dialog"),
        );
        assert_ne!(id, 0);
        let title = cpu.read_u32_le(id + 20).unwrap();
        assert_ne!(title, 0x50001000);
        assert_eq!(cpu.read_mem(title, 2).unwrap(), [0, 0]);
        cpu.write_mem(0x50001000, &[0xff, 0xff]).unwrap();
        assert_eq!(cpu.read_mem(title, 2).unwrap(), [0, 0]);
        assert!(k.owns_system_block(id));
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 6);
        cpu.write_mem(0x1200, &[0; 40]).unwrap();
        assert_eq!(cpu.read_u32_le(id + 28).unwrap(), 0x55);
        cpu.write_arg(0, id).unwrap();
        let mut released = 0;
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut k,
                &mut d,
                entry("DestroyPropertySheetPage"),
                256,
                |pc, cpu, _, _| {
                    assert_eq!(pc, 0x6200);
                    assert_eq!(cpu.read_arg(1).unwrap(), 1);
                    assert_eq!(cpu.read_arg(2).unwrap(), id);
                    released += 1;
                    0
                }
            ),
            1
        );
        assert_eq!(released, 1);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
        assert_eq!(k.heap.free_bytes(), before);
        assert!(k.property_sheets.pages.is_empty());
    }
    #[test]
    fn modal_sheet_uses_native_init_apply_destroy_and_page_release_without_leaks() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        page(&mut cpu, 0x1200, 0x1300);
        put(&mut cpu, 0x1300, &[5]);
        let before = k.heap.free_bytes();
        // A direct descriptor array is owned by the sheet after this call.
        put(&mut cpu, 0x1100, &[40, 8, 0, 0, 0, 0, 1, 0, 0x1200, 0]);
        cpu.write_arg(0, 0x1100).unwrap();
        let mut init = 0;
        let mut apply = 0;
        let mut release = 0;
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("PropertySheetW"),
            2000,
            |pc, cpu, k, _| {
                if pc == 0x6200 {
                    if cpu.read_arg(1).unwrap() == 1 {
                        release += 1;
                    }
                    return 1;
                }
                assert_eq!(pc, 0x6100);
                let hwnd = cpu.read_arg(0).unwrap();
                let msg = cpu.read_arg(1).unwrap();
                if msg == 0x110 {
                    init += 1;
                    // Serialize during a native WM_INITDIALOG callback, then
                    // resume the same owned page and continuation from archive.
                    use pocket_snapshot::fields::{FieldSet, Plan};
                    let saved = k.capture_snapshot().unwrap();
                    let mut archive = Vec::new();
                    Plan::new(&saved).unwrap().write(&mut archive).unwrap();
                    pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
                        .unwrap()
                        .restore(k)
                        .unwrap();
                    let psp = cpu.read_arg(3).unwrap();
                    assert_eq!(cpu.read_u32_le(psp + 28).unwrap(), 0x55);
                    let root = k.window_parents[&hwnd];
                    k.posted_messages.push_back((root, 0x111, 1, 0));
                }
                if msg == 0x4e {
                    let p = cpu.read_arg(3).unwrap();
                    if cpu.read_u32_le(p + 8).unwrap() == PSN_APPLY {
                        apply += 1;
                    }
                    k.window_extra.insert((hwnd, 0), 0);
                    return 1;
                }
                0
            },
        );
        assert_eq!(result, 1);
        assert_eq!((init, apply, release), (1, 1, 1));
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
        assert!(k.property_sheets.pages.is_empty());
        assert!(k.property_sheets.sheets.is_empty());
        assert!(k.modal_dialog.is_none());
        assert_eq!(k.heap.free_bytes(), before);
    }

    #[test]
    fn invalid_second_inline_page_rolls_back_descriptors_references_and_frames() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        page(&mut cpu, 0x1200, 0x1300);
        put(&mut cpu, 0x1228, &[0]);
        put(&mut cpu, 0x1300, &[5]);
        put(&mut cpu, 0x1100, &[40, 8, 0, 0, 0, 0, 2, 0, 0x1200, 0]);
        let before = k.heap.free_bytes();
        cpu.write_arg(0, 0x1100).unwrap();
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("PropertySheetW"),
            256,
            |_, _, _, _| panic!("Invalid sheets must not invoke application code"),
        );
        assert_eq!(result, u32::MAX);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
        assert!(k.property_sheets.pages.is_empty());
        assert!(k.property_sheets.sheets.is_empty());
        assert_eq!(k.heap.free_bytes(), before);
    }
    #[test]
    fn create_callback_veto_closes_and_releases_the_modal_transaction() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        page(&mut cpu, 0x1200, 0x1300);
        put(&mut cpu, 0x1300, &[5]);
        put(&mut cpu, 0x1100, &[40, 8, 0, 0, 0, 0, 1, 0, 0x1200, 0]);
        let before = k.heap.free_bytes();
        cpu.write_arg(0, 0x1100).unwrap();
        let mut released = 0;
        let result = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("PropertySheetW"),
            2000,
            |pc, cpu, _, _| {
                assert_eq!(pc, 0x6200);
                if cpu.read_arg(1).unwrap() == 1 {
                    released += 1;
                }
                0
            },
        );
        assert_eq!(result, u32::MAX);
        assert_eq!(released, 1);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
        assert!(k.property_sheets.pages.is_empty());
        assert!(k.property_sheets.sheets.is_empty());
        assert!(k.modal_dialog.is_none());
        assert_eq!(k.heap.free_bytes(), before);
    }
    #[test]
    fn apply_and_cancel_veto_keep_the_sheet_alive_until_the_next_request() {
        for (command, code, result) in [(1, PSN_APPLY, 1), (2, PSN_QUERYCANCEL, 2)] {
            let (mut cpu, mut k, mut d) = framework_setup();
            cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
                .unwrap();
            page(&mut cpu, 0x1200, 0x1300);
            put(&mut cpu, 0x1300, &[5]);
            put(&mut cpu, 0x1100, &[40, 8, 0, 0, 0, 0, 1, 0, 0x1200, 0]);
            let before = k.heap.free_bytes();
            cpu.write_arg(0, 0x1100).unwrap();
            let mut attempts = 0;
            assert_eq!(
                drive_with(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    entry("PropertySheetW"),
                    3000,
                    |pc, cpu, k, _| {
                        if pc == 0x6200 {
                            return 1;
                        }
                        let hwnd = cpu.read_arg(0).unwrap();
                        let msg = cpu.read_arg(1).unwrap();
                        if msg == 0x110 {
                            let root = k.window_parents[&hwnd];
                            k.posted_messages.push_back((root, 0x111, command, 0));
                        }
                        if msg == 0x4e {
                            let nm = cpu.read_arg(3).unwrap();
                            let veto = cpu.read_u32_le(nm + 8).unwrap() == code && attempts == 0;
                            if cpu.read_u32_le(nm + 8).unwrap() == code {
                                attempts += 1;
                            }
                            k.window_extra.insert((hwnd, 0), u32::from(veto));
                            if veto {
                                let root = k.window_parents[&hwnd];
                                k.posted_messages.push_back((root, 0x111, command, 0));
                            }
                            return 1;
                        }
                        0
                    }
                ),
                result
            );
            assert_eq!(attempts, 2);
            assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
            assert_eq!(k.heap.free_bytes(), before);
        }
    }
    #[test]
    fn modeless_sheet_transfers_ownership_until_normal_window_destruction() {
        let (mut cpu, mut k, mut d) = framework_setup();
        k.framebuffer.resize(640, 480);
        k.set_classic_windows(true);
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::WRITE | Prot::EXEC)
            .unwrap();
        page(&mut cpu, 0x1200, 0x1300);
        page(&mut cpu, 0x1228, 0x1300);
        put(&mut cpu, 0x1300, &[5]);
        // The CE6 shell stores its caption with a counted trailing NUL.
        k.image_base = 0x1000;
        let title: Vec<_> = "Taskbar and Start Menu\0".encode_utf16().collect();
        let mut strings = vec![0u8; 2]; // slot zero
        strings.extend((title.len() as u16).to_le_bytes());
        strings.extend(title.into_iter().flat_map(u16::to_le_bytes));
        strings.extend([0u8; 28]);
        cpu.write_mem(0x1800, &strings).unwrap();
        k.resources.push(pocket_pe::ResourceEntry {
            ty: ResourceKey::Id(6),
            name: ResourceKey::Id(1),
            data_rva: 0x800,
            size: strings.len() as u32,
            codepage: 0,
            native_leaves: Vec::new(),
        });
        put(
            &mut cpu,
            0x1100,
            &[40, 8 | MODELESS, 0, 0, 0, 1, 2, 0, 0x1200, 0],
        );
        let before = k.heap.free_bytes();
        cpu.write_arg(0, 0x1100).unwrap();
        let hwnd = drive_with(
            &mut cpu,
            &mut k,
            &mut d,
            entry("PropertySheetW"),
            2000,
            |_, _, _, _| 1,
        );
        assert_ne!(hwnd, 0);
        assert_ne!(hwnd, u32::MAX);
        let panel = k.controls.panel(hwnd).unwrap();
        assert_eq!(panel.caption.as_deref(), Some("Taskbar and Start Menu"));
        assert!(panel.w >= 264 && panel.h >= 268, "sheet bounds: {panel:?}");
        assert!(panel.x > 0 && panel.y > 0);
        assert!(panel.x + panel.w <= 640 && panel.y + panel.h <= 480);
        assert_eq!(k.property_sheets.sheets.len(), 1);
        let token = *k.property_sheets.sheets.keys().next().unwrap();
        let tab = k.property_sheets.sheets[&token].tab;
        let first = k.property_sheets.sheets[&token].pages[0];
        let first_hwnd = k.property_sheets.pages[&first].hwnd;
        let (x, y, _, _) = k.native_window_screen_rect(first_hwnd).unwrap();
        assert_eq!((x, y), (panel.x + 12, panel.y + 48));

        let mut killed = 0;
        for code in [-552i32, -551] {
            if code == -551 {
                k.controls.get_mut(tab).unwrap().tab.selected = Some(1);
            }
            put(&mut cpu, 0x1900, &[tab, TAB, code as u32]);
            for (i, value) in [hwnd, 0x4e, TAB, 0x1900].into_iter().enumerate() {
                cpu.write_arg(i as u8, value).unwrap();
            }
            let mut message = entry("SendMessageW");
            message.dll = "coredll.dll".into();
            drive_with(&mut cpu, &mut k, &mut d, message, 2000, |pc, cpu, k, _| {
                if pc == 0x6100 && cpu.read_arg(1).unwrap() == 0x4e {
                    let notification = cpu.read_arg(3).unwrap();
                    if cpu.read_u32_le(notification + 8).unwrap() == PSN_KILLACTIVE {
                        killed += 1;
                    }
                    k.window_extra.insert((cpu.read_arg(0).unwrap(), 0), 0);
                }
                1
            });
        }
        assert_eq!(killed, 1);
        let sheet = &k.property_sheets.sheets[&token];
        assert_eq!(sheet.selected, 1);
        assert!(
            !k.controls
                .panel(k.property_sheets.pages[&first].hwnd)
                .unwrap()
                .visible
        );
        assert!(
            k.controls
                .panel(k.property_sheets.pages[&sheet.pages[1]].hwnd)
                .unwrap()
                .visible
        );
        cpu.write_arg(0, hwnd).unwrap();
        let mut destroy = entry("DestroyWindow");
        destroy.dll = "coredll.dll".into();
        let mut release = 0;
        assert_eq!(
            drive_with(&mut cpu, &mut k, &mut d, destroy, 2000, |pc, cpu, _, _| {
                if pc == 0x6200 && cpu.read_arg(1).unwrap() == 1 {
                    release += 1;
                }
                0
            }),
            1
        );
        assert_eq!(release, 2);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 5);
        assert!(k.property_sheets.pages.is_empty());
        assert!(k.property_sheets.sheets.is_empty());
        assert_eq!(k.heap.free_bytes(), before);
    }
}
