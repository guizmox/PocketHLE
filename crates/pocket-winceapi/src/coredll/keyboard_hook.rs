use super::*;
use pocket_kernel::keyboard_hook::{Callback, Registration, HANDLE};

const WH_KEYBOARD_LL: u32 = 20;
const MAX_CHARACTERS: u32 = 256;
const KEY_DOWN: u32 = 0x80;

pub(super) fn register(dispatcher: &mut WinCeDispatcher) {
    dispatcher.register_handler("coredll.dll", "SetWindowsHookExW", install);
    dispatcher.register_handler("coredll.dll", "UnhookWindowsHookEx", uninstall);
    dispatcher.register_handler("coredll.dll", "CallNextHookEx", call_next);
    dispatcher.register_handler("coredll.dll", "PostKeybdMessage", post_keybd_message);
}

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn install(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let kind = ctx.arg_u32(0)?;
    let callback = ctx.arg_u32(1)?;
    let target_thread = ctx.arg_u32(3)?;
    if kind != WH_KEYBOARD_LL || target_thread != 0 {
        return fail(ctx, 1428); // ERROR_INVALID_FILTER_PROC
    }
    let code = callback & !1;
    let size = if callback & 1 == 0 { 4 } else { 2 };
    if code == 0
        || !code.is_multiple_of(size)
        || ctx.cpu.check_guest_access(code, size, Prot::EXEC).is_err()
    {
        return fail(ctx, 1428);
    }
    let Some((pid, keyboard)) = &ctx.kernel.window_aux.desktop_input else {
        return fail(ctx, ERROR_NOT_SUPPORTED);
    };
    if ctx.kernel.window_aux.keyboard_hook.is_some() || !keyboard.register(*pid) {
        return fail(ctx, ERROR_NOT_SUPPORTED);
    }
    ctx.kernel.window_aux.keyboard_hook = Some(Registration {
        thread: ctx.kernel.current_thread,
        callback,
    });
    ctx.kernel.set_classic_windows(true);
    log::debug!("WH_KEYBOARD_LL installed at 0x{callback:08x}");
    Ok(DispatchOutcome::ReturnedR0(HANDLE))
}

fn uninstall(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != HANDLE || ctx.kernel.window_aux.keyboard_hook.take().is_none() {
        return fail(ctx, ERROR_INVALID_HANDLE);
    }
    if let Some((pid, keyboard)) = &ctx.kernel.window_aux.desktop_input {
        keyboard.remove(*pid);
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn call_next(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // The emulated desktop exposes one slot for WH_KEYBOARD_LL.
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Deliver a desktop keyboard event on the installing guest thread. Returning
/// to the message thunk restores its call frame and releases the scratch data.
pub(super) fn service(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let aux = &mut ctx.kernel.window_aux;
    let thread = ctx.kernel.current_thread;
    let thunk = ctx.thunk.thunk_va;
    let stack = ctx.cpu.read_reg(ArmReg::Sp)?;
    if let Some(frame) = &aux.keyboard_callback {
        if frame.thread == thread && frame.thunk == thunk && frame.frame.sp == stack {
            let frame = aux.keyboard_callback.take().unwrap();
            let consumed = ctx.cpu.read_reg(ArmReg::R0)? != 0;
            log::trace!(
                "WH_KEYBOARD_LL key=0x{:02x} down={} consumed={consumed}",
                frame.request.vk,
                frame.request.down
            );
            ctx.kernel.heap.free(frame.parameter);
            let _ = frame.request.result.send(consumed);
            for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                .into_iter()
                .zip(frame.frame.args)
            {
                ctx.cpu.write_reg(reg, value)?;
            }
            ctx.cpu.write_reg(ArmReg::Lr, frame.frame.lr)?;
        }
        return Ok(None);
    }
    let Some(hook) = aux.keyboard_hook.filter(|hook| hook.thread == thread) else {
        return Ok(None);
    };
    let Some(request) = aux
        .desktop_input
        .as_ref()
        .and_then(|(pid, keyboard)| keyboard.take(*pid))
    else {
        return Ok(None);
    };
    let Some(parameter) = ctx.kernel.heap.alloc(20) else {
        return Ok(None);
    };
    let frame = GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        sp: stack,
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
    };
    let mut bytes = [0; 20];
    bytes[..4].copy_from_slice(&u32::from(request.vk).to_le_bytes());
    bytes[8..12].copy_from_slice(&(if request.down { 0u32 } else { 0x80 }).to_le_bytes());
    bytes[12..16].copy_from_slice(&(monotonic_ms() as u32).to_le_bytes());
    if let Err(error) = ctx.cpu.write_mem(parameter, &bytes) {
        ctx.kernel.heap.free(parameter);
        return Err(error.into());
    }
    ctx.kernel.window_aux.keyboard_callback = Some(Callback {
        request,
        frame,
        thunk,
        thread,
        parameter,
    });
    let notification = ctx.kernel.window_aux.keyboard_callback.as_ref().unwrap();
    ctx.cpu.write_reg(ArmReg::R0, 0)?;
    ctx.cpu.write_reg(
        ArmReg::R1,
        if notification.request.down {
            WM_KEYDOWN
        } else {
            WM_KEYUP
        },
    )?;
    ctx.cpu.write_reg(ArmReg::R2, parameter)?;
    ctx.cpu.write_reg(ArmReg::Lr, thunk)?;
    Ok(Some(DispatchOutcome::JumpTo(hook.callback)))
}

fn post_keybd_message(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let target = ctx.arg_u32(0)?;
    let vk = ctx.arg_u32(1)?;
    let down = ctx.arg_u32(2)? & KEY_DOWN != 0;
    let count = ctx.arg_u32(3)?;
    let characters = ctx.arg_u32(5)?;
    log::trace!(
        "PostKeybdMessage target={target:#x} vk={vk:#x} count={count} characters={characters:#x}"
    );

    if vk > 255 || count > MAX_CHARACTERS {
        return fail(ctx, 87);
    }
    let mut events = Vec::with_capacity(count as usize + 1);
    if vk != 0 {
        events.push(if down {
            InputEvent::KeyDown { vk: vk as u16 }
        } else {
            InputEvent::KeyUp { vk: vk as u16 }
        });
    }
    if count != 0 {
        if characters == 0
            || ctx
                .cpu
                .check_guest_access(characters, count * 4, Prot::READ)
                .is_err()
        {
            return fail(ctx, 87);
        }
        for i in 0..count {
            let character = ctx.cpu.read_u32_le(characters + i * 4)?;
            // The input is a UINT buffer. The character message carries its
            // low UTF-16 word, as the original CE keyboard API does.
            let Some(character) = char::from_u32(character & 0xffff) else {
                return fail(ctx, 87);
            };
            events.push(InputEvent::Text { character });
        }
    }
    if target == u32::MAX {
        if let Some((_, keyboard)) = &ctx.kernel.window_aux.desktop_input {
            return if keyboard.inject(&events) {
                Ok(DispatchOutcome::ReturnedR0(1))
            } else {
                fail(ctx, 8)
            };
        }
    }
    let target = if target == 0 || target == u32::MAX {
        input_window(ctx.kernel)
    } else {
        target
    };
    if ctx.kernel.window_threads.get(&target) != Some(&ctx.kernel.current_thread) {
        return fail(ctx, 1400);
    }
    if ctx
        .kernel
        .posted_messages
        .len()
        .saturating_add(events.len())
        > 16384
    {
        return fail(ctx, 8);
    }
    for event in events {
        if let Some((message, wp, lp)) = input_to_message(ctx.kernel, event) {
            ctx.kernel
                .posted_messages
                .push_back((target, message, wp, lp));
        }
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}
