//! Bounded window metadata and deferred layouts using the ordinary geometry path.
use super::*;
use pocket_kernel::window_aux::{
    supported_position_flags, DeferFrame, PropertyName, WindowBatch, WindowChange, MAX_BATCHES,
    MAX_POSITIONS, MAX_PROPERTIES, POSITION_BYTES,
};

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    for (name, handler) in [
        ("SetProp", set_prop as crate::Handler),
        ("SetPropW", set_prop),
        ("GetProp", get_prop),
        ("GetPropW", get_prop),
        ("RemoveProp", remove_prop),
        ("RemovePropW", remove_prop),
        ("GetAssociatedMenu", associated_menu),
        ("BeginDeferWindowPos", begin),
        ("DeferWindowPos", defer),
        ("EndDeferWindowPos", end),
    ] {
        d.register_handler(dll, name, handler);
    }
}
fn live(k: &KernelState, hwnd: u32) -> bool {
    k.window_rects.contains_key(&hwnd)
        || k.window_classes.contains_key(&hwnd)
        || k.controls.get(hwnd).is_some()
        || k.controls.panel(hwnd).is_some()
}
fn owner(k: &KernelState, hwnd: u32) -> usize {
    k.window_threads.get(&hwnd).copied().unwrap_or(0)
}
fn parent_of(k: &KernelState, hwnd: u32) -> u32 {
    k.window_parents
        .get(&hwnd)
        .copied()
        .or_else(|| k.controls.get(hwnd).map(|c| c.parent))
        .unwrap_or(0)
}
fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn property(ctx: &mut CallCtx<'_>) -> Result<Option<(u32, PropertyName)>, KernelError> {
    let (hwnd, pointer) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    if !live(ctx.kernel, hwnd) || pointer == 0 {
        set_thread_error(ctx, if pointer == 0 { 87 } else { 1400 });
        return Ok(None);
    }
    if pointer <= 0xffff {
        return Ok(Some((hwnd, PropertyName::Atom(pointer as u16))));
    }
    let mut name = Vec::new();
    for i in 0..256u32 {
        let Some(address) = pointer.checked_add(i * 2) else {
            set_thread_error(ctx, 87);
            return Ok(None);
        };
        match ctx.cpu.check_guest_access(address, 2, Prot::READ) {
            Ok(()) => (),
            Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
            Err(_) => {
                set_thread_error(ctx, 87);
                return Ok(None);
            }
        }
        let unit = ctx.cpu.read_u16_le(address)?;
        if unit == 0 {
            return Ok(Some((hwnd, PropertyName::Text(name))));
        }
        name.push(unit);
    }
    set_thread_error(ctx, 87);
    Ok(None)
}
fn set_prop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some((hwnd, name)) = property(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let value = ctx.arg_u32(2)?;
    let properties = &mut ctx.kernel.window_aux.properties;
    if !properties.get(&hwnd).is_some_and(|p| p.contains_key(&name))
        && properties.values().map(|p| p.len()).sum::<usize>() >= MAX_PROPERTIES
    {
        return fail(ctx, 8);
    }
    if (!properties.contains_key(&hwnd) && properties.len() >= 4096)
        || properties
            .get(&hwnd)
            .is_some_and(|p| p.len() >= 256 && !p.contains_key(&name))
    {
        return fail(ctx, 8);
    }
    properties.entry(hwnd).or_default().insert(name, value);
    Ok(DispatchOutcome::ReturnedR0(1))
}
fn get_prop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some((hwnd, name)) = property(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .window_aux
            .properties
            .get(&hwnd)
            .and_then(|p| p.get(&name))
            .copied()
            .unwrap_or(0),
    ))
}
fn remove_prop(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let Some((hwnd, name)) = property(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let properties = &mut ctx.kernel.window_aux.properties;
    let value = properties
        .get_mut(&hwnd)
        .and_then(|p| p.remove(&name))
        .unwrap_or(0);
    if properties.get(&hwnd).is_some_and(|p| p.is_empty()) {
        properties.remove(&hwnd);
    }
    Ok(DispatchOutcome::ReturnedR0(value))
}
fn associated_menu(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if !live(ctx.kernel, hwnd) {
        return fail(ctx, 1400);
    }
    let direct = ctx
        .kernel
        .window_menus
        .get(&hwnd)
        .copied()
        .filter(|m| *m != 0);
    let bars = &ctx.kernel.gdi.shell_menus.bars;
    let menu = direct
        .or_else(|| bars.get(&hwnd).map(|b| b.menu))
        .or_else(|| {
            bars.iter()
                .filter(|(_, b)| b.owner == hwnd && b.menu != 0)
                .min_by_key(|(h, _)| **h)
                .map(|(_, b)| b.menu)
        })
        .unwrap_or(0);
    Ok(DispatchOutcome::ReturnedR0(menu))
}
fn begin(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let count = ctx.arg_u32(0)? as i32;
    if count < 0 {
        return fail(ctx, 87);
    }
    let aux = &ctx.kernel.window_aux;
    if count as usize > MAX_POSITIONS || aux.batches.len() + aux.frames.len() >= MAX_BATCHES {
        return fail(ctx, 8);
    }
    let mut positions = Vec::new();
    if positions.try_reserve(count as usize).is_err() {
        return fail(ctx, 8);
    }
    let DispatchOutcome::ReturnedR0(handle) = do_alloc(ctx, POSITION_BYTES)? else {
        unreachable!()
    };
    if handle == 0 {
        return fail(ctx, 8);
    }
    ctx.kernel.window_aux.batches.insert(
        handle,
        WindowBatch {
            thread: ctx.kernel.current_thread,
            parent: None,
            positions,
        },
    );
    Ok(DispatchOutcome::ReturnedR0(handle))
}
fn abandon(ctx: &mut CallCtx<'_>, handle: u32, error: u32) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.window_aux.batches.remove(&handle).is_some() {
        ctx.kernel.heap.free(handle);
    }
    fail(ctx, error)
}
fn valid_position(k: &KernelState, v: &[u32; 7], thread: usize, p: Option<u32>) -> Result<(), u32> {
    if !live(k, v[0]) {
        return Err(1400);
    }
    if owner(k, v[0]) != thread {
        return Err(5);
    }
    if !supported_position_flags(v[6]) {
        return Err(50);
    }
    let parent = parent_of(k, v[0]);
    if p.is_some_and(|p| p != parent) {
        return Err(87);
    }
    if v[6] & 4 == 0
        && !matches!(v[1], 0 | 1 | 0xffff_ffff | 0xffff_fffe)
        && (!live(k, v[1]) || parent_of(k, v[1]) != parent)
    {
        return Err(1400);
    }
    Ok(())
}
fn defer(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let mut v = [0; 7];
    for (i, value) in v.iter_mut().enumerate() {
        *value = ctx.arg_u32(i as u8 + 1)?;
    }
    let Some(batch) = ctx.kernel.window_aux.batches.get(&handle) else {
        return fail(ctx, 6);
    };
    if batch.thread != ctx.kernel.current_thread {
        return fail(ctx, 5);
    }
    if let Err(code) = valid_position(ctx.kernel, &v, batch.thread, batch.parent) {
        return abandon(ctx, handle, code);
    }
    let p = parent_of(ctx.kernel, v[0]);
    let batch = ctx.kernel.window_aux.batches.get_mut(&handle).unwrap();
    if let Some(old) = batch.positions.iter_mut().find(|old| old[0] == v[0]) {
        // Later NOMOVE/NOSIZE/NOZORDER preserves the earlier request for that field.
        for (flag, indices) in [
            (1, &[4usize, 5][..]),
            (2, &[2usize, 3][..]),
            (4, &[1usize][..]),
        ] {
            if v[6] & flag != 0 {
                for &i in indices {
                    v[i] = old[i];
                }
                v[6] = (v[6] & !flag) | (old[6] & flag);
            }
        }
        if v[6] & 0xc0 == 0 {
            v[6] |= old[6] & 0xc0;
        }
        *old = v;
    } else {
        if batch.positions.len() >= MAX_POSITIONS || batch.positions.try_reserve(1).is_err() {
            return abandon(ctx, handle, 8);
        }
        batch.positions.push(v);
    }
    batch.parent = Some(p);
    Ok(DispatchOutcome::ReturnedR0(handle))
}
fn end(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thread = ctx.kernel.current_thread;
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    if let Some(i) = ctx
        .kernel
        .window_aux
        .frames
        .iter()
        .rposition(|f| f.thread == thread && f.sp == sp && f.thunk == ctx.thunk.thunk_va)
    {
        crate::ce_notify::finish_window_call(ctx)?.ok_or(KernelError::SharedState(
            "deferred geometry lost its window callback",
        ))?;
        let frame = ctx.kernel.window_aux.frames.remove(i);
        return advance(ctx, frame);
    }
    let handle = ctx.arg_u32(0)?;
    let Some(batch) = ctx.kernel.window_aux.batches.get(&handle) else {
        return fail(ctx, 6);
    };
    if batch.thread != thread {
        return fail(ctx, 5);
    }
    if let Some(error) = batch
        .positions
        .iter()
        .find_map(|v| valid_position(ctx.kernel, v, thread, batch.parent).err())
    {
        return abandon(ctx, handle, error);
    }
    let batch = ctx.kernel.window_aux.batches.remove(&handle).unwrap();
    let mut frame = DeferFrame {
        handle,
        thread,
        thunk: ctx.thunk.thunk_va,
        sp,
        pending: Default::default(),
    };
    if frame.pending.try_reserve(batch.positions.len()).is_err() {
        ctx.kernel.heap.free(handle);
        return fail(ctx, 8);
    }
    // Commit every geometry before entering the first guest notification.
    for mut values in batch.positions {
        let old_client = apply_window_pos_values(ctx, values);
        if let Some((x, y, w, h)) = ctx
            .kernel
            .window_rects
            .get(&values[0])
            .copied()
            .or_else(|| {
                ctx.kernel
                    .controls
                    .get(values[0])
                    .map(|c| (c.x, c.y, c.w, c.h))
            })
        {
            values[2..6].copy_from_slice(&[x as u32, y as u32, w as u32, h as u32]);
        }
        frame.pending.push_back(WindowChange {
            values,
            old_client,
            size_sent: false,
        });
    }
    advance(ctx, frame)
}
fn advance(ctx: &mut CallCtx<'_>, mut frame: DeferFrame) -> Result<DispatchOutcome, KernelError> {
    let result = (|| {
        while let Some(mut change) = frame.pending.pop_front() {
            let hwnd = change.values[0];
            if !live(ctx.kernel, hwnd) {
                continue;
            }
            if !change.size_sent {
                change.size_sent = true;
                let result = notify_window_resize(ctx, hwnd, change.old_client)?;
                frame.pending.push_front(change);
                if matches!(result, DispatchOutcome::JumpTo(_)) {
                    return Ok(Some(result));
                }
                continue;
            }
            let proc = ctx.kernel.window_procs.get(&hwnd).copied().unwrap_or({
                if hwnd == FAKE_HWND {
                    ctx.kernel.wnd_proc
                } else {
                    0
                }
            });
            if proc == 0 {
                continue;
            }
            ctx.cpu.write_mem(
                frame.handle,
                &change
                    .values
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )?;
            return crate::ce_notify::begin_window_call(ctx, proc, [hwnd, 0x47, 0, frame.handle])
                .map(Some);
        }
        Ok(None)
    })();
    match result {
        Ok(Some(outcome)) => {
            ctx.kernel.window_aux.frames.push(frame);
            Ok(outcome)
        }
        Ok(None) => {
            ctx.kernel.heap.free(frame.handle);
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        Err(error) => {
            ctx.kernel.heap.free(frame.handle);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests;
