//! Numeric controls share ordinary WM_SETTEXT, EDIT notifications and geometry.
use super::*;
use pocket_kernel::controls::updown::{Stage, UpDownFrame, MAX_FRAMES, SCRATCH_BYTES};
pub(super) const CHANGE: u32 = 0x7fff_ff02;
fn frame(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    result: u32,
    modal: bool,
    scroll: bool,
) -> Result<UpDownFrame, KernelError> {
    Ok(UpDownFrame {
        thread: ctx.kernel.current_thread,
        thunk: ctx.thunk.thunk_va,
        frame: GuestCallFrame {
            args: [
                ctx.arg_u32(0)?,
                ctx.arg_u32(1)?,
                ctx.arg_u32(2)?,
                ctx.arg_u32(3)?,
            ],
            sp: ctx.cpu.read_reg(ArmReg::Sp)?,
            lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        },
        hwnd,
        scratch: 0,
        result,
        stage: Stage::Resize,
        modal,
        scroll,
        resize: Default::default(),
    })
}
fn fail(ctx: &mut CallCtx<'_>, error: u32) -> DispatchOutcome {
    set_thread_error(ctx, error);
    DispatchOutcome::ReturnedR0(0)
}
fn probe(ctx: &mut CallCtx<'_>, p: u32, n: u32, prot: Prot) -> Result<bool, KernelError> {
    match ctx.cpu.check_guest_access(p, n, prot) {
        Ok(()) if p != 0 => Ok(true),
        Err(e @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => Err(e.into()),
        _ => {
            set_thread_error(ctx, 87);
            Ok(false)
        }
    }
}
fn reserve(ctx: &mut CallCtx<'_>) -> bool {
    if ctx.kernel.controls.updown_frames.len() >= MAX_FRAMES
        || ctx.kernel.controls.updown_frames.try_reserve(1).is_err()
    {
        set_thread_error(ctx, 8);
        false
    } else {
        true
    }
}
fn allocate(ctx: &mut CallCtx<'_>, f: &mut UpDownFrame) -> Result<bool, KernelError> {
    if f.scratch != 0 {
        return Ok(true);
    }
    let DispatchOutcome::ReturnedR0(p) = do_alloc(ctx, SCRATCH_BYTES)? else {
        unreachable!()
    };
    f.scratch = p;
    if p == 0 {
        set_thread_error(ctx, 8);
    }
    Ok(p != 0)
}
fn restore(ctx: &mut CallCtx<'_>, f: &UpDownFrame) -> Result<(), KernelError> {
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(f.frame.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, f.frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, f.frame.lr)?;
    Ok(())
}
fn finish(ctx: &mut CallCtx<'_>, f: UpDownFrame) -> Result<DispatchOutcome, KernelError> {
    if f.scratch != 0 {
        ctx.kernel.heap.free(f.scratch);
    }
    restore(ctx, &f)?;
    Ok(if f.modal {
        DispatchOutcome::JumpTo(f.thunk)
    } else {
        DispatchOutcome::ReturnedR0(f.result)
    })
}
fn buddy_value(k: &KernelState, hwnd: u32) -> Option<i32> {
    let c = k.controls.get(hwnd)?;
    if c.style & 2 == 0 {
        return None;
    }
    c.updown.parse(&k.controls.get(c.updown.buddy)?.text)
}
fn buddy(ctx: &CallCtx<'_>, hwnd: u32) -> Option<u32> {
    let c = ctx.kernel.controls.get(hwnd)?;
    (c.style & 2 != 0 && c.updown.buddy != 0 && ctx.kernel.controls.get(c.updown.buddy).is_some())
        .then_some(c.updown.buddy)
}
fn align(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> std::collections::VecDeque<(u32, Option<(i32, i32)>)> {
    let mut resize = std::collections::VecDeque::new();
    let Some(c) = ctx.kernel.controls.get(hwnd).cloned() else {
        return resize;
    };
    if c.style & 12 == 0 || c.updown.aligned_buddy == c.updown.buddy {
        return resize;
    }
    let Some(b) = ctx.kernel.controls.get(c.updown.buddy) else {
        return resize;
    };
    if b.w <= 0 || b.h <= 0 {
        return resize;
    }
    let (x, y, w, h) = (b.x, b.y, b.w, b.h);
    let width = c.w.max(16).min(w);
    let left = c.style & 8 != 0;
    let values = [
        c.updown.buddy,
        0,
        (x.saturating_add(if left { width } else { 0 })) as u32,
        y as u32,
        (w - width) as u32,
        h as u32,
        0x14,
    ];
    let old = apply_window_pos_values(ctx, values);
    resize.push_back((values[0], old));
    let values = [
        hwnd,
        0,
        if left {
            x
        } else {
            x.saturating_add(w).saturating_sub(width)
        } as u32,
        y as u32,
        width as u32,
        h as u32,
        0x14,
    ];
    let old = apply_window_pos_values(ctx, values);
    resize.push_back((hwnd, old));
    ctx.kernel
        .controls
        .get_mut(hwnd)
        .unwrap()
        .updown
        .aligned_buddy = c.updown.buddy;
    resize
}
pub(super) fn initialize(ctx: &mut CallCtx<'_>, hwnd: u32) {
    let Some(c) = ctx.kernel.controls.get(hwnd) else {
        return;
    };
    if c.class != ControlClass::UpDown {
        return;
    }
    if c.style & 0x10 != 0 {
        let siblings = ctx.kernel.controls.children_of(c.parent);
        if let Some(i) = siblings.iter().position(|h| *h == hwnd) {
            if let Some(&b) = i.checked_sub(1).and_then(|i| siblings.get(i)).filter(|h| {
                ctx.kernel
                    .controls
                    .get(**h)
                    .is_some_and(|c| c.class == ControlClass::Edit)
            }) {
                ctx.kernel.controls.get_mut(hwnd).unwrap().updown.buddy = b;
            }
        }
    }
    if let Some(value) = buddy_value(ctx.kernel, hwnd) {
        ctx.kernel.controls.get_mut(hwnd).unwrap().updown.position = value;
    }
    // Initial controls have no completed creation to synchronously re-enter.
    // Their first layout queues ordinary size messages before WM_INITDIALOG.
    for (h, old) in align(ctx, hwnd) {
        if old != window_client_size(ctx.kernel, h) {
            if let Some((w, hgt)) = ctx.kernel.window_rects.get(&h).map(|r| (r.2, r.3)) {
                queue_window_size(ctx.kernel, h, w, hgt);
            }
        }
    }
}
fn scroll(ctx: &mut CallCtx<'_>, hwnd: u32) {
    let Some(c) = ctx.kernel.controls.get(hwnd) else {
        return;
    };
    let (p, message, value) = (
        c.parent,
        if c.style & 0x40 != 0 { 0x114 } else { 0x115 },
        (c.updown.position as u32 & 0xffff) << 16,
    );
    if ctx.kernel.posted_messages.len() > 254 {
        set_thread_error(ctx, 1816);
        return;
    }
    ctx.kernel
        .posted_messages
        .push_back((p, message, value | 4, hwnd));
    ctx.kernel.posted_messages.push_back((p, message, 8, hwnd));
}
fn advance(ctx: &mut CallCtx<'_>, mut f: UpDownFrame) -> Result<DispatchOutcome, KernelError> {
    let result = (|| {
        while let Some((hwnd, old)) = f.resize.pop_front() {
            if !window_exists(ctx.kernel, hwnd) {
                continue;
            }
            let outcome = notify_window_resize(ctx, hwnd, old)?;
            if matches!(outcome, DispatchOutcome::JumpTo(_)) {
                f.stage = Stage::Resize;
                return Ok(Some(outcome));
            }
        }
        if let Some(b) = buddy(ctx, f.hwnd) {
            if !allocate(ctx, &mut f)? {
                return Ok(Some(DispatchOutcome::ReturnedR0(0)));
            }
            let c = ctx.kernel.controls.get(f.hwnd).unwrap();
            let text = c.updown.text(c.style & 0x80 == 0);
            let bytes = text
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            ctx.cpu.write_mem(f.scratch + 20, &bytes)?;
            ctx.cpu.write_reg(ArmReg::R0, b)?;
            ctx.cpu.write_reg(ArmReg::R1, 0x0c)?;
            ctx.cpu.write_reg(ArmReg::R2, 0)?;
            ctx.cpu.write_reg(ArmReg::R3, f.scratch + 20)?;
            ctx.cpu.write_reg(ArmReg::Lr, f.thunk)?;
            let outcome = send_message_w(ctx)?;
            if matches!(outcome, DispatchOutcome::JumpTo(_)) {
                f.stage = Stage::Buddy;
                return Ok(Some(outcome));
            }
        }
        Ok(None)
    })();
    match result {
        Ok(Some(outcome @ DispatchOutcome::JumpTo(_))) => {
            ctx.kernel.controls.updown_frames.push(f);
            Ok(outcome)
        }
        Ok(Some(_)) => {
            f.result = 0;
            finish(ctx, f)
        }
        Ok(None) => {
            if f.scroll {
                scroll(ctx, f.hwnd);
            }
            finish(ctx, f)
        }
        Err(e) => {
            if f.scratch != 0 {
                ctx.kernel.heap.free(f.scratch);
            }
            Err(e)
        }
    }
}
fn release_error(
    ctx: &mut CallCtx<'_>,
    f: UpDownFrame,
    error: KernelError,
) -> Result<DispatchOutcome, KernelError> {
    if f.scratch != 0 {
        ctx.kernel.heap.free(f.scratch);
    }
    Err(error)
}
pub(super) fn resume(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.controls.updown_frames.is_empty() {
        return Ok(None);
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(i) = ctx.kernel.controls.updown_frames.iter().rposition(|f| {
        f.thread == ctx.kernel.current_thread && f.thunk == ctx.thunk.thunk_va && f.frame.sp == sp
    }) else {
        return Ok(None);
    };
    let mut f = ctx.kernel.controls.updown_frames.remove(i);
    let result = match f.stage {
        Stage::Resize => match crate::ce_notify::finish_window_call(ctx) {
            Ok(Some(_)) => advance(ctx, f),
            Ok(None) => release_error(
                ctx,
                f,
                KernelError::SharedState("numeric layout lost its callback"),
            ),
            Err(error) => release_error(ctx, f, error),
        },
        Stage::Buddy => match finish_control_notify(ctx) {
            Ok(Some(outcome @ DispatchOutcome::JumpTo(_))) => {
                ctx.kernel.controls.updown_frames.push(f);
                Ok(outcome)
            }
            Ok(_) => {
                if f.scroll {
                    scroll(ctx, f.hwnd);
                }
                finish(ctx, f)
            }
            Err(error) => release_error(ctx, f, error),
        },
        Stage::Notify => {
            let prepared = (|| {
                let Some(c) = ctx.kernel.controls.get(f.hwnd) else {
                    return Ok(None);
                };
                let veto = if ctx.kernel.controls.panel(c.parent).is_some() {
                    ctx.kernel
                        .window_extra
                        .get(&(c.parent, 0))
                        .copied()
                        .unwrap_or(0)
                        != 0
                } else {
                    ctx.cpu.read_reg(ArmReg::R0)? != 0
                };
                if veto {
                    return Ok(None);
                }
                if ctx.kernel.posted_messages.len() > 254 {
                    set_thread_error(ctx, 1816);
                    return Ok(None);
                }
                Ok(Some(ctx.cpu.read_u32_le(f.scratch + 16)? as i32))
            })();
            match prepared {
                Ok(Some(delta)) => {
                    let c = ctx.kernel.controls.get_mut(f.hwnd).unwrap();
                    c.updown.position = c.updown.step(delta, c.style & 1 != 0);
                    repaint_controls(ctx);
                    advance(ctx, f)
                }
                Ok(None) => {
                    f.result = 0;
                    finish(ctx, f)
                }
                Err(error) => release_error(ctx, f, error),
            }
        }
    };
    result.map(Some)
}
pub(super) fn dispatch(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    msg: u32,
    wp: u32,
    lp: u32,
    modal: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let Some(c) = ctx
        .kernel
        .controls
        .get(hwnd)
        .filter(|c| c.class == ControlClass::UpDown)
        .cloned()
    else {
        return Ok(None);
    };
    let is_step = msg == CHANGE;
    if !is_step && !(0x465..=0x472).contains(&msg) {
        return Ok(None);
    }
    if is_step {
        if !c.enabled || !matches!(wp as i32, -1 | 1) {
            return Ok(Some(fail(ctx, 87)));
        }
        if ctx.kernel.posted_messages.len() > 254 {
            return Ok(Some(fail(ctx, 1816)));
        }
        if ctx
            .kernel
            .window_procs
            .get(&c.parent)
            .is_some_and(|p| *p != 0)
            && ctx
                .kernel
                .window_threads
                .get(&c.parent)
                .copied()
                .unwrap_or(0)
                != ctx.kernel.current_thread
        {
            return Ok(Some(fail(ctx, 5)));
        }
    }
    if let Some(b) = buddy(ctx, hwnd) {
        if ctx.kernel.window_threads.get(&b).copied().unwrap_or(0) != ctx.kernel.current_thread {
            return Ok(Some(fail(ctx, 5)));
        }
    }
    if msg == 0x469
        && wp != 0
        && ctx.kernel.window_threads.get(&wp).copied().unwrap_or(0) != ctx.kernel.current_thread
    {
        return Ok(Some(fail(ctx, 5)));
    }
    let mut result = 0;
    match msg {
        0x466 => {
            return Ok(Some(DispatchOutcome::ReturnedR0(
                (c.updown.upper as u32 & 0xffff) | ((c.updown.lower as u32 & 0xffff) << 16),
            )))
        }
        0x46a => return Ok(Some(DispatchOutcome::ReturnedR0(c.updown.buddy))),
        0x46e => return Ok(Some(DispatchOutcome::ReturnedR0(c.updown.base))),
        0x470 => {
            if (wp != 0 && !probe(ctx, wp, 4, Prot::WRITE)?)
                || (lp != 0 && !probe(ctx, lp, 4, Prot::WRITE)?)
            {
                return Ok(Some(DispatchOutcome::ReturnedR0(0)));
            }
            if wp != 0 {
                ctx.cpu.write_mem(wp, &c.updown.lower.to_le_bytes())?;
            }
            if lp != 0 {
                ctx.cpu.write_mem(lp, &c.updown.upper.to_le_bytes())?;
            }
            return Ok(Some(DispatchOutcome::ReturnedR0(0)));
        }
        0x468 | 0x472 => {
            if msg == 0x472 && lp != 0 && !probe(ctx, lp, 4, Prot::WRITE)? {
                return Ok(Some(DispatchOutcome::ReturnedR0(0)));
            }
            let value = buddy_value(ctx.kernel, hwnd);
            let error = u32::from(value.is_none());
            if let Some(n) = value {
                ctx.kernel.controls.get_mut(hwnd).unwrap().updown.position = n;
            }
            let position = ctx.kernel.controls.get(hwnd).unwrap().updown.position as u32;
            if msg == 0x472 && lp != 0 {
                ctx.cpu.write_mem(lp, &error.to_le_bytes())?;
            }
            return Ok(Some(DispatchOutcome::ReturnedR0(if msg == 0x472 {
                position
            } else {
                position & 0xffff | error << 16
            })));
        }
        0x46b => {
            if wp != 1 {
                return Ok(Some(fail(ctx, 50)));
            }
            if !probe(ctx, lp, 8, Prot::READ)? {
                return Ok(Some(DispatchOutcome::ReturnedR0(0)));
            }
            let (seconds, inc) = (ctx.cpu.read_u32_le(lp)?, ctx.cpu.read_u32_le(lp + 4)?);
            if seconds != 0 {
                return Ok(Some(fail(ctx, 50)));
            }
            if inc == 0 || inc > i32::MAX as u32 {
                return Ok(Some(fail(ctx, 87)));
            }
            ctx.kernel.controls.get_mut(hwnd).unwrap().updown.increment = inc;
            return Ok(Some(DispatchOutcome::ReturnedR0(1)));
        }
        0x46c => {
            if wp != 0 {
                if !probe(ctx, lp, 8, Prot::WRITE)? {
                    return Ok(Some(DispatchOutcome::ReturnedR0(0)));
                }
                ctx.cpu.write_mem(
                    lp,
                    &[0u32.to_le_bytes(), c.updown.increment.to_le_bytes()].concat(),
                )?;
            }
            return Ok(Some(DispatchOutcome::ReturnedR0(1)));
        }
        0x469 => {
            if lp != 0 {
                return Ok(Some(fail(ctx, 87)));
            }
            if wp != 0
                && ctx
                    .kernel
                    .controls
                    .get(wp)
                    .is_none_or(|b| b.class != ControlClass::Edit || b.parent != c.parent)
            {
                return Ok(Some(fail(ctx, 1400)));
            }
            result = c.updown.buddy;
        }
        0x46d => {
            if !matches!(wp, 10 | 16) {
                return Ok(Some(fail(ctx, 87)));
            }
            result = c.updown.base;
        }
        0x467 | 0x471 => {
            result = if msg == 0x467 {
                c.updown.position as u32 & 0xffff
            } else {
                c.updown.position as u32
            };
        }
        _ => (),
    }
    if !reserve(ctx) {
        return Ok(Some(DispatchOutcome::ReturnedR0(0)));
    }
    let mut f = frame(ctx, hwnd, result, modal, is_step)?;
    if !allocate(ctx, &mut f)? {
        return Ok(Some(DispatchOutcome::ReturnedR0(0)));
    }
    let prepared = (|| {
        if is_step {
            if let Some(n) = buddy_value(ctx.kernel, hwnd) {
                ctx.kernel.controls.get_mut(hwnd).unwrap().updown.position = n;
            }
            let proc = ctx.kernel.window_procs.get(&c.parent).copied().unwrap_or(0);
            let delta = (wp as i32) * c.updown.increment as i32;
            if proc != 0 {
                let pos = ctx.kernel.controls.get(hwnd).unwrap().updown.position;
                ctx.cpu.write_mem(
                    f.scratch,
                    &[hwnd, c.id, (-722i32) as u32, pos as u32, delta as u32]
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )?;
                if ctx.kernel.controls.panel(c.parent).is_some() {
                    ctx.kernel.window_extra.insert((c.parent, 0), 0);
                }
                for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                    .into_iter()
                    .zip([c.parent, 0x4e, c.id, f.scratch])
                {
                    ctx.cpu.write_reg(r, v)?;
                }
                ctx.cpu.write_reg(ArmReg::Lr, f.thunk)?;
                f.stage = Stage::Notify;
                return Ok(Some(proc));
            }
            let child = ctx.kernel.controls.get_mut(hwnd).unwrap();
            child.updown.position = child.updown.step(delta, child.style & 1 != 0);
        } else {
            let u = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().updown;
            match msg {
                0x465 => {
                    u.lower = (lp >> 16) as i16 as i32;
                    u.upper = lp as i16 as i32;
                    u.position = u.clamp(u.position);
                }
                0x46f => {
                    u.lower = wp as i32;
                    u.upper = lp as i32;
                    u.position = u.clamp(u.position);
                }
                0x467 | 0x471 => {
                    u.position = u.clamp(if msg == 0x467 {
                        lp as i16 as i32
                    } else {
                        lp as i32
                    });
                }
                0x469 => {
                    if u.buddy != wp {
                        u.aligned_buddy = 0;
                    }
                    u.buddy = wp;
                }
                0x46d => u.base = wp,
                _ => (),
            }
        }
        if msg == 0x469 {
            f.resize = align(ctx, hwnd);
        }
        repaint_controls(ctx);
        Ok(None)
    })();
    match prepared {
        Ok(Some(proc)) => {
            ctx.kernel.controls.updown_frames.push(f);
            Ok(Some(DispatchOutcome::JumpTo(proc)))
        }
        Ok(None) => advance(ctx, f).map(Some),
        Err(error) => release_error(ctx, f, error).map(Some),
    }
}
