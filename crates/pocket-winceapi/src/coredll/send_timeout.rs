//! Explorer's taskbar asks another UI thread for WM_GETICON. Synchronous
//! replies run on the recipient's pump, with a bounded cooperative wait.
use super::*;
use pocket_kernel::{
    timed_send::{Callback as SendCallback, Operation as SendOperation, Pending as PendingSend},
    NotifyMessageFrame,
};

const MAX_PENDING: usize = 256;
const MAX_CALLBACKS: usize = 128;
const TIMEOUT: u32 = 1460;

pub(super) fn register(d: &mut WinCeDispatcher, dll: &str) {
    d.register_handler(dll, "SendMessageTimeout", send);
}

pub(crate) fn pending_call(ctx: &CallCtx<'_>) -> bool {
    ctx.kernel
        .timed_send
        .callbacks
        .iter()
        .any(|c| c.thread == ctx.kernel.current_thread)
        || ctx
            .kernel
            .timed_send
            .pending
            .iter()
            .any(|p| p.sender == ctx.kernel.current_thread)
}
pub(crate) fn owns_call(ctx: &CallCtx<'_>) -> bool {
    crate::import_name(ctx.thunk) == "SendMessageTimeout" || pending_call(ctx)
}

fn expired(kernel: &KernelState, p: &PendingSend) -> bool {
    kernel
        .wait_deadlines
        .get(&(p.sender, p.thunk, p.sp))
        .is_none_or(|d| monotonic_ms() >= *d)
}
fn restore_callback(ctx: &mut CallCtx<'_>, c: &SendCallback) -> Result<(), KernelError> {
    let index = ctx
        .kernel
        .notify_message_frames
        .iter()
        .rposition(|f| {
            f.thread == c.thread
                && f.thunk == c.thunk
                && f.frame.sp == c.sp
                && f.recipients.is_empty()
        })
        .ok_or_else(|| KernelError::Dispatch("synchronous send frame missing".into()))?;
    let f = ctx.kernel.notify_message_frames.remove(index);
    restore(ctx, f.frame)
}
fn wake_window_thread(kernel: &mut KernelState, thread: usize) {
    if let Some(t) = thread
        .checked_sub(1)
        .and_then(|i| kernel.threads.get_mut(i))
    {
        t.sleep_until_ms = 0;
    }
}
fn wait(ctx: &mut CallCtx<'_>, deadline: u64) -> Result<Option<DispatchOutcome>, KernelError> {
    let now = monotonic_ms();
    if now >= deadline {
        return Ok(None);
    }
    if let Some(index) = ctx.kernel.current_thread.checked_sub(1) {
        ctx.kernel.threads[index].sleep_until_ms = deadline;
        return park_worker_and_reevaluate(ctx);
    }
    if let Some(out) = resume_worker_reenter(ctx)? {
        return Ok(Some(out));
    }
    std::thread::sleep(std::time::Duration::from_millis((deadline - now).min(1)));
    Ok(Some(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)))
}

fn live(kernel: &KernelState, hwnd: u32) -> bool {
    kernel.window_rects.contains_key(&hwnd)
        || kernel.controls.get(hwnd).is_some()
        || kernel.controls.panel(hwnd).is_some()
        || hwnd == FAKE_HWND && !kernel.window_aux.classic.enabled
}

fn thread_live(kernel: &KernelState, owner: usize) -> bool {
    if owner == 0 {
        return kernel.main_thread.exit_code.is_none();
    }
    owner
        .checked_sub(1)
        .and_then(|i| kernel.threads.get(i))
        .is_some_and(|t| !t.finished)
}

fn frame(ctx: &mut CallCtx<'_>) -> Result<GuestCallFrame, KernelError> {
    Ok(GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        sp: ctx.cpu.read_reg(ArmReg::Sp)?,
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
    })
}

fn restore(ctx: &mut CallCtx<'_>, frame: GuestCallFrame) -> Result<(), KernelError> {
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(frame.args)
    {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
    Ok(())
}

fn fail(ctx: &mut CallCtx<'_>, code: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, code);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn output(
    ctx: &mut CallCtx<'_>,
    address: u32,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    if address != 0 {
        if !crate::native_com::access(ctx, address, 4, Prot::WRITE)? {
            return fail(ctx, 87);
        }
        ctx.cpu.write_mem(address, &result.to_le_bytes())?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn prune(kernel: &mut KernelState) {
    let invalid: Vec<_> = kernel
        .timed_send
        .pending
        .iter()
        .filter_map(|pending| {
            if !thread_live(kernel, pending.sender) {
                return Some((pending.id, None));
            }
            let error = if !live(kernel, pending.args[0]) || !thread_live(kernel, pending.recipient)
            {
                Some(1400)
            } else if expired(kernel, pending) && pending.result.is_none() {
                Some(TIMEOUT)
            } else {
                None
            };
            error.map(|code| (pending.id, Some(code)))
        })
        .collect();
    for (id, error) in invalid {
        if let Some(code) = error {
            reply(kernel, id, Err(code));
        } else {
            kernel.timed_send.pending.retain(|p| p.id != id);
        }
    }
    let dead: Vec<_> = kernel
        .timed_send
        .callbacks
        .iter()
        .filter(|c| !thread_live(kernel, c.thread))
        .map(|c| c.thread)
        .collect();
    kernel
        .timed_send
        .callbacks
        .retain(|c| !dead.contains(&c.thread));
}

fn reply(kernel: &mut KernelState, id: u64, result: Result<u32, u32>) {
    let expired = kernel
        .timed_send
        .pending
        .iter()
        .find(|p| p.id == id)
        .is_some_and(|p| expired(kernel, p));
    let Some(pending) = kernel
        .timed_send
        .pending
        .iter_mut()
        .find(|p| p.id == id && p.result.is_none())
    else {
        return;
    };
    pending.result = Some(if result.is_ok() && expired {
        Err(TIMEOUT)
    } else {
        result
    });
    let (sender, thunk, sp) = (pending.sender, pending.thunk, pending.sp);
    if let Some(thread) = sender
        .checked_sub(1)
        .and_then(|i| kernel.threads.get_mut(i))
    {
        thread.sleep_until_ms = 0;
    }
    if let Some(deadline) = kernel.wait_deadlines.get_mut(&(sender, thunk, sp)) {
        *deadline = 0;
    }
}

pub(super) fn ready(kernel: &KernelState, owner: usize) -> bool {
    kernel.timed_send.pending.iter().any(|p| {
        (p.sender == owner && (p.result.is_some() || expired(kernel, p)))
            || (p.recipient == owner && !p.delivered && p.result.is_none())
    })
}

fn callback_at(ctx: &mut CallCtx<'_>, pending: bool) -> Result<Option<usize>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    Ok(ctx.kernel.timed_send.callbacks.iter().rposition(|c| {
        c.thread == ctx.kernel.current_thread
            && c.thunk == ctx.thunk.thunk_va
            && c.sp == sp
            && c.pending.is_some() == pending
    }))
}

fn invoke(
    ctx: &mut CallCtx<'_>,
    args: [u32; 4],
    pending: Option<u64>,
    output: u32,
    operation: SendOperation,
) -> Result<DispatchOutcome, KernelError> {
    let saved = frame(ctx)?;
    let proc = ctx
        .kernel
        .window_procs
        .get(&args[0])
        .copied()
        .filter(|&p| p != 0 && Some(p) != builtin_window_proc(ctx.kernel, args[0]));
    ctx.kernel.timed_send.callbacks.push(SendCallback {
        thread: ctx.kernel.current_thread,
        thunk: ctx.thunk.thunk_va,
        sp: saved.sp,
        pending,
        output,
        builtin: proc.is_none(),
        operation,
    });
    ctx.kernel.notify_message_frames.push(NotifyMessageFrame {
        thread: ctx.kernel.current_thread,
        thunk: ctx.thunk.thunk_va,
        frame: saved,
        recipients: Vec::new(),
    });
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(args)
    {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
    if operation == SendOperation::EnableWindow {
        crate::window_enable::enable(ctx)
    } else if operation == SendOperation::DestroyWindow {
        destroy_window(ctx)
    } else if let Some(proc) = proc {
        Ok(DispatchOutcome::JumpTo(proc))
    } else {
        send_message_local(ctx)
    }
}

/// GetMessage/PeekMessage and normal SendMessageTimeout waits service incoming
/// sends on their own thread. A callback returns through that same API thunk.
pub(super) fn service(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if let Some(index) = callback_at(ctx, true)? {
        let callback = ctx.kernel.timed_send.callbacks.remove(index);
        if callback.operation != SendOperation::Message {
            let outcome = if callback.operation == SendOperation::EnableWindow {
                crate::window_enable::enable(ctx)?
            } else {
                destroy_window(ctx)?
            };
            match outcome {
                DispatchOutcome::ReturnedR0(value) => ctx.cpu.write_reg(ArmReg::R0, value)?,
                other => {
                    ctx.kernel.timed_send.callbacks.push(callback);
                    return Ok(Some(other));
                }
            }
        } else if callback.builtin {
            if let Some(outcome) = resume_notify_builtin(ctx)? {
                match outcome {
                    DispatchOutcome::ReturnedR0(value) => ctx.cpu.write_reg(ArmReg::R0, value)?,
                    other => {
                        ctx.kernel.timed_send.callbacks.push(callback);
                        return Ok(Some(other));
                    }
                }
            }
        }
        let value = ctx.cpu.read_reg(ArmReg::R0)?;
        reply(ctx.kernel, callback.pending.unwrap(), Ok(value));
        restore_callback(ctx, &callback)?;
    }
    if ctx.kernel.dll_notification_frame.is_some() {
        return Ok(None);
    }
    prune(ctx.kernel);
    for _ in 0..MAX_PENDING {
        let Some(index) = ctx.kernel.timed_send.pending.iter().position(|p| {
            p.recipient == ctx.kernel.current_thread && !p.delivered && p.result.is_none()
        }) else {
            return Ok(None);
        };
        let (id, args, operation) = {
            let pending = &mut ctx.kernel.timed_send.pending[index];
            pending.delivered = true;
            (pending.id, pending.args, pending.operation)
        };
        if ctx.kernel.timed_send.callbacks.len() >= MAX_CALLBACKS {
            reply(ctx.kernel, id, Err(1816));
            continue;
        }
        let outcome = invoke(ctx, args, Some(id), 0, operation)?;
        let value = match outcome {
            DispatchOutcome::ReturnedR0(value) => value,
            DispatchOutcome::ReturnedR0R1(value, _) => value,
            other => return Ok(Some(other)),
        };
        let callback = ctx.kernel.timed_send.callbacks.pop().unwrap();
        restore_callback(ctx, &callback)?;
        reply(ctx.kernel, id, Ok(value));
    }
    Ok(None)
}

fn send(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(index) = callback_at(ctx, false)? {
        let callback = ctx.kernel.timed_send.callbacks.remove(index);
        let mut result = ctx.cpu.read_reg(ArmReg::R0)?;
        if callback.builtin {
            if let Some(outcome) = resume_notify_builtin(ctx)? {
                match outcome {
                    DispatchOutcome::ReturnedR0(value) => result = value,
                    other => {
                        ctx.kernel.timed_send.callbacks.push(callback);
                        return Ok(other);
                    }
                }
            }
        }
        restore_callback(ctx, &callback)?;
        return output(ctx, callback.output, result);
    }
    if let Some(outcome) = service(ctx)? {
        return Ok(outcome);
    }
    let owner = ctx.kernel.current_thread;
    let key = (owner, ctx.thunk.thunk_va, ctx.cpu.read_reg(ArmReg::Sp)?);
    if let Some(index) = ctx
        .kernel
        .timed_send
        .pending
        .iter()
        .position(|p| (p.sender, p.thunk, p.sp) == key)
    {
        let pending = &ctx.kernel.timed_send.pending[index];
        if let Some(result) = pending.result {
            let output_address = pending.output;
            ctx.kernel.timed_send.pending.remove(index);
            ctx.kernel.wait_deadlines.remove(&key);
            return match result {
                Ok(value) => output(ctx, output_address, value),
                Err(code) => fail(ctx, code),
            };
        }
        let deadline = ctx.kernel.wait_deadlines[&(pending.sender, pending.thunk, pending.sp)];
        return Ok(wait(ctx, deadline)?.unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)));
    }
    let args = [
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
    ];
    let flags = ctx.arg_u32(4)?;
    let timeout = ctx.arg_u32(5)?;
    let result_pointer = ctx.arg_u32(6)?;
    if flags != 0 {
        return fail(ctx, 87);
    } // CE 6 advertises SMTO_NORMAL only.
    if args[0] == 0xffff {
        return fail(ctx, 50);
    }
    if pocket_kernel::taskbar::is_foreign_handle(args[0]) {
        if args[1] == 0x7f {
            if let Some(icon) = ctx.kernel.taskbar_window_icon(args[0]) {
                return output(ctx, result_pointer, icon);
            }
        }
        return fail(
            ctx,
            if ctx
                .kernel
                .shell_registration
                .taskbar_windows
                .foreign
                .contains_key(&args[0])
            {
                50
            } else {
                1400
            },
        );
    }
    if !live(ctx.kernel, args[0]) {
        return fail(ctx, 1400);
    }
    if result_pointer != 0 && !crate::native_com::access(ctx, result_pointer, 4, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    let recipient = window_thread(ctx.kernel, args[0]);
    if !thread_live(ctx.kernel, recipient) {
        return fail(ctx, 1400);
    }
    if recipient == owner {
        if ctx.kernel.timed_send.callbacks.len() >= MAX_CALLBACKS {
            return fail(ctx, 1816);
        }
        let outcome = invoke(ctx, args, None, result_pointer, SendOperation::Message)?;
        let value = match outcome {
            DispatchOutcome::ReturnedR0(value) => value,
            DispatchOutcome::ReturnedR0R1(value, _) => value,
            other => return Ok(other),
        };
        let callback = ctx.kernel.timed_send.callbacks.pop().unwrap();
        restore_callback(ctx, &callback)?;
        return output(ctx, result_pointer, value);
    }
    if timeout == 0 {
        return fail(ctx, TIMEOUT);
    }
    if ctx.kernel.timed_send.pending.len() >= MAX_PENDING {
        return fail(ctx, 1816);
    }
    let Some(id) = ctx.kernel.timed_send.next_id.checked_add(1) else {
        return fail(ctx, 1816);
    };
    ctx.kernel.timed_send.next_id = id;
    let deadline = monotonic_ms().saturating_add(u64::from(timeout));
    ctx.kernel.wait_deadlines.insert(key, deadline);
    ctx.kernel.timed_send.pending.push(PendingSend {
        id,
        sender: owner,
        thunk: key.1,
        sp: key.2,
        output: result_pointer,
        recipient,
        args,
        operation: SendOperation::Message,
        result: None,
        delivered: false,
    });
    wake_window_thread(ctx.kernel, recipient);
    Ok(wait(ctx, deadline)?.unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)))
}

/// CE Messenger disposes its startup window from the primary thread. Its
/// destruction procedure must run on the window thread, so PostQuitMessage
/// ends that startup pump rather than the application's main UI pump.
pub(super) fn destroy_on_owner(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if ctx
        .kernel
        .window_destroy_frames
        .iter()
        .any(|frame| (frame.thread, frame.thunk, frame.frame.sp) == key)
    {
        return Ok(None);
    }
    operation_on_owner(ctx, SendOperation::DestroyWindow)
}

/// Ordinary synchronous sends share the owner-thread queue and callback frames
/// with timed sends; they return the procedure's LRESULT directly.
pub(super) fn message_on_owner(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    operation_on_owner(ctx, SendOperation::Message)
}

pub(crate) fn enable_on_owner(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    operation_on_owner(ctx, SendOperation::EnableWindow)
}

fn operation_on_owner(
    ctx: &mut CallCtx<'_>,
    operation: SendOperation,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    prune(ctx.kernel);
    if let Some(index) = ctx
        .kernel
        .timed_send
        .pending
        .iter()
        .position(|p| (p.sender, p.thunk, p.sp) == key && p.operation == operation)
    {
        let pending = &ctx.kernel.timed_send.pending[index];
        if let Some(result) = pending.result {
            ctx.kernel.timed_send.pending.remove(index);
            ctx.kernel.wait_deadlines.remove(&key);
            return Ok(Some(match result {
                Ok(value) => DispatchOutcome::ReturnedR0(value),
                Err(code) => fail(ctx, code)?,
            }));
        }
        let deadline = ctx.kernel.wait_deadlines[&(pending.sender, pending.thunk, pending.sp)];
        return Ok(Some(
            wait(ctx, deadline)?.unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)),
        ));
    }
    let hwnd = ctx.arg_u32(0)?;
    let recipient = window_thread(ctx.kernel, hwnd);
    if recipient == key.0 || !live(ctx.kernel, hwnd) {
        return Ok(None);
    }
    if operation == SendOperation::DestroyWindow && ctx.kernel.dll_notification_frame.is_some() {
        // The receiving message pump defers synchronous sends until DLL
        // notifications finish. Waiting here would park the loader callback
        // on a destroy that cannot start. CE requires the window's owner
        // thread to destroy it.
        return fail(ctx, 5).map(Some);
    }
    if !thread_live(ctx.kernel, recipient) {
        return fail(ctx, 1400).map(Some);
    }
    if ctx.kernel.timed_send.pending.len() >= MAX_PENDING {
        return fail(ctx, 1816).map(Some);
    }
    let Some(id) = ctx.kernel.timed_send.next_id.checked_add(1) else {
        return fail(ctx, 1816).map(Some);
    };
    ctx.kernel.timed_send.next_id = id;
    let deadline = monotonic_ms().saturating_add(u64::from(u32::MAX));
    ctx.kernel.wait_deadlines.insert(key, deadline);
    let args = [
        hwnd,
        if matches!(
            operation,
            SendOperation::EnableWindow | SendOperation::Message
        ) {
            ctx.arg_u32(1)?
        } else {
            0
        },
        if operation == SendOperation::Message {
            ctx.arg_u32(2)?
        } else {
            0
        },
        if operation == SendOperation::Message {
            ctx.arg_u32(3)?
        } else {
            0
        },
    ];
    ctx.kernel.timed_send.pending.push(PendingSend {
        id,
        sender: key.0,
        thunk: key.1,
        sp: key.2,
        output: 0,
        recipient,
        args,
        operation,
        result: None,
        delivered: false,
    });
    wake_window_thread(ctx.kernel, recipient);
    Ok(Some(
        wait(ctx, deadline)?.unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(ctx: &mut CallCtx<'_>, values: &[u32]) {
        for (i, &value) in values.iter().enumerate() {
            if i < 4 {
                ctx.cpu.write_arg(i as u8, value).unwrap();
            } else {
                let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
                ctx.cpu
                    .write_mem(sp + (i as u32 - 4) * 4, &value.to_le_bytes())
                    .unwrap();
            }
        }
    }
    fn windows(kernel: &mut KernelState) {
        kernel.window_rects.insert(0x111, (0, 0, 100, 100));
        kernel.window_procs.insert(0x111, 0x2100);
        kernel.window_threads.insert(0x111, 1);
        kernel.threads.push(GuestThread::new(
            0x2100, 0, 0x9000, 0x1000, 0x2200, 0, 0xdead7c00, [0; 17],
        ));
    }

    #[test]
    fn dll_notification_cannot_wait_for_foreign_window_destruction() {
        use pocket_kernel::dll_lifecycle::DllContinuation;
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel
            .modules
            .push(super::super::tests::lifecycle_test_module(
                0x30000000, 0x30001000,
            ));
        kernel
            .begin_dll_notifications(&mut cpu, 3, DllContinuation::Resume(0x11000))
            .unwrap()
            .unwrap();
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        args(&mut ctx, &[0x111, 0, 0, 0]);
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.kernel.recorded_error(0), Some(5));
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(ctx.kernel.window_rects.contains_key(&0x111));
    }

    #[test]
    fn a_foreign_window_destruction_keeps_quit_on_the_window_thread() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel.window_classes.insert(0x111, "startup".into());
        let sender = super::super::tests::dummy_thunk();
        let mut receiver = sender.clone();
        receiver.thunk_va += 32;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &sender,
        };
        args(&mut ctx, &[0x111, 0, 0, 0]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(sender.thunk_va)
        );
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x2000, 0, 0, 0]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x5566).unwrap();
        assert_eq!(
            service(&mut ctx).unwrap(),
            Some(DispatchOutcome::JumpTo(0x2100))
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_DESTROY);
        ctx.cpu.write_reg(ArmReg::R0, 7).unwrap();
        post_quit_message(&mut ctx).unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            service(&mut ctx).unwrap(),
            Some(DispatchOutcome::JumpTo(0x2100))
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x82);
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(service(&mut ctx).unwrap(), None);
        assert!(!ctx.kernel.window_rects.contains_key(&0x111));
        assert_eq!(
            ctx.kernel.threads[0].messages.front(),
            Some(&(WM_QUIT, 7, 0))
        );
        assert!(!ctx
            .kernel
            .posted_messages
            .iter()
            .any(|message| message.1 == WM_QUIT));
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x2000);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x5566);
        ctx.kernel.current_thread = 0;
        ctx.thunk = &sender;
        args(&mut ctx, &[0x111, 0, 0, 0]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
    }

    #[test]
    fn reciprocal_ordinary_sends_service_each_owner_without_consuming_the_waiting_call() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel.window_rects.insert(0x112, (0, 0, 100, 100));
        kernel.window_procs.insert(0x112, 0x2200);
        kernel.window_threads.insert(0x112, 0);
        let sender = super::super::tests::dummy_thunk();
        let mut receiver = sender.clone();
        receiver.thunk_va += 32;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &sender,
        };
        args(&mut ctx, &[0x111, 0xc123, 10, 20]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(sender.thunk_va)
        );
        ctx.kernel.threads[0].saved_regs = read_guest_regs(ctx.cpu).unwrap();
        ctx.kernel.threads[0].saved_regs[15] = sender.thunk_va;
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x112, 0xc124, 30, 40]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x5566).unwrap();
        // Waiting in SendMessage also services the first incoming call.
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x2100)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0xc123);
        ctx.cpu.write_reg(ArmReg::R0, 7).unwrap();
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(sender.thunk_va)
        );
        ctx.kernel.current_thread = 0;
        ctx.thunk = &sender;
        args(&mut ctx, &[0x111, 0xc123, 10, 20]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x2200)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0xc124);
        // Zero is a legitimate LRESULT, not an HWND to dispatch again.
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(7)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x4455);
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x112, 0xc124, 30, 40]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x5566).unwrap();
        assert_eq!(
            send_message_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x5566);
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
        assert!(ctx.kernel.notify_message_frames.is_empty());
        assert!(ctx.kernel.wait_deadlines.is_empty());
    }

    #[test]
    fn foreign_reply_runs_on_receiver_and_restores_both_calls() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        let sender = super::super::tests::dummy_thunk();
        let mut receiver = sender.clone();
        receiver.thunk_va += 32;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &sender,
        };
        ctx.cpu.write_mem(0x1800, &[0xcc; 4]).unwrap();
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        args(&mut ctx, &[0x111, 0x7f, 1, 0, 0, 1000, 0x1800]);
        assert_eq!(
            send(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(sender.thunk_va)
        );
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0xcccccccc);
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x2000, 0, 0, 0]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x5566).unwrap();
        assert_eq!(
            service(&mut ctx).unwrap(),
            Some(DispatchOutcome::JumpTo(0x2100))
        );
        assert_eq!(ctx.kernel.current_thread, 1);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x111);
        ctx.cpu.write_reg(ArmReg::R0, 0xdead1234).unwrap();
        assert_eq!(service(&mut ctx).unwrap(), None);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x2000);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x5566);
        ctx.kernel.current_thread = 0;
        ctx.thunk = &sender;
        args(&mut ctx, &[0x111, 0x7f, 1, 0]);
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0xdead1234);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x4455);
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
    }

    #[test]
    fn timeout_and_destroyed_recipient_leave_result_untouched() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        ctx.cpu.write_mem(0x1800, &[0xcc; 4]).unwrap();
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 1000, 0x1800]);
        assert!(matches!(
            send(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(_)
        ));
        let p = &ctx.kernel.timed_send.pending[0];
        ctx.kernel
            .wait_deadlines
            .insert((p.sender, p.thunk, p.sp), 0);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(0), Some(TIMEOUT));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0xcccccccc);
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(matches!(
            send(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(_)
        ));
        ctx.kernel.window_rects.remove(&0x111);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(0), Some(1400));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0xcccccccc);
    }

    #[test]
    fn same_thread_result_and_invalid_output_follow_ce_contract() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel.window_threads.insert(0x111, 0);
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        ctx.cpu.write_reg(ArmReg::Lr, 0x4455).unwrap();
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 0, 0x1800]);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::JumpTo(0x2100));
        ctx.cpu.write_reg(ArmReg::R0, 99).unwrap();
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(1));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 99);
        assert_eq!(ctx.cpu.read_reg(ArmReg::Lr).unwrap(), 0x4455);
        ctx.cpu.map_region(0x6000, 0x1000, Prot::READ).unwrap();
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 1000, 0x6000]);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(0), Some(87));
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
    }

    #[test]
    fn a_late_callback_cannot_replace_a_timeout_with_success() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        let sender = super::super::tests::dummy_thunk();
        let mut receiver = sender.clone();
        receiver.thunk_va += 32;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &sender,
        };
        ctx.cpu.write_mem(0x1800, &[0xcc; 4]).unwrap();
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 1000, 0x1800]);
        assert!(matches!(
            send(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(_)
        ));
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x2000, 0, 0, 0]);
        assert!(matches!(
            service(&mut ctx).unwrap(),
            Some(DispatchOutcome::JumpTo(_))
        ));
        let p = &ctx.kernel.timed_send.pending[0];
        ctx.kernel
            .wait_deadlines
            .insert((p.sender, p.thunk, p.sp), 0);
        ctx.cpu.write_reg(ArmReg::R0, 99).unwrap();
        assert_eq!(service(&mut ctx).unwrap(), None);
        ctx.kernel.current_thread = 0;
        ctx.thunk = &sender;
        args(&mut ctx, &[0x111, 0x7f, 0, 0]);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(0), Some(TIMEOUT));
        assert_eq!(ctx.cpu.read_u32_le(0x1800).unwrap(), 0xcccccccc);
    }
    #[test]
    fn receiver_continuation_and_guest_deadline_survive_archive_roundtrip() {
        use pocket_snapshot::fields::{FieldSet, Plan};
        for ordinary in [false, true] {
            let send_call = if ordinary { send_message_w } else { send };
            let mut cpu = super::super::tests::scanf_cpu();
            let mut kernel = super::super::tests::fresh_kernel();
            windows(&mut kernel);
            let sender = super::super::tests::dummy_thunk();
            let mut receiver = sender.clone();
            receiver.thunk_va += 32;
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &sender,
            };
            args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 10000, 0x1800]);
            send_call(&mut ctx).unwrap();
            let deadline = *ctx.kernel.wait_deadlines.values().next().unwrap();
            ctx.kernel.current_thread = 1;
            ctx.thunk = &receiver;
            args(&mut ctx, &[0x2000, 0, 0, 0]);
            assert_eq!(
                service(&mut ctx).unwrap(),
                Some(DispatchOutcome::JumpTo(0x2100))
            );
            let saved = ctx.kernel.capture_snapshot().unwrap();
            let mut archive = Vec::new();
            Plan::new(&saved).unwrap().write(&mut archive).unwrap();
            let mut restored = super::super::tests::fresh_kernel();
            pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
                .unwrap()
                .restore(&mut restored)
                .unwrap();
            assert_eq!(*restored.wait_deadlines.values().next().unwrap(), deadline);
            assert_eq!(restored.notify_message_frames.len(), 1);
            ctx.kernel = &mut restored;
            ctx.cpu.write_reg(ArmReg::R0, 123).unwrap();
            assert_eq!(service(&mut ctx).unwrap(), None);
            assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 0x2000);
            ctx.kernel.current_thread = 0;
            ctx.thunk = &sender;
            assert_eq!(
                send_call(&mut ctx).unwrap(),
                DispatchOutcome::ReturnedR0(if ordinary { 123 } else { 1 })
            );
            assert_eq!(
                ctx.cpu.read_u32_le(0x1800).unwrap(),
                if ordinary { 0 } else { 123 }
            );
            assert!(ctx.kernel.timed_send.pending.is_empty());
            assert!(ctx.kernel.timed_send.callbacks.is_empty());
            assert!(ctx.kernel.notify_message_frames.is_empty());
        }
    }
    #[test]
    fn abandoning_a_receiver_wakes_the_sender_with_cancellation() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        let sender = super::super::tests::dummy_thunk();
        let mut receiver = sender.clone();
        receiver.thunk_va += 32;
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &sender,
        };
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 10000, 0x1800]);
        send(&mut ctx).unwrap();
        ctx.kernel.current_thread = 1;
        ctx.thunk = &receiver;
        args(&mut ctx, &[0x2000, 0, 0, 0]);
        service(&mut ctx).unwrap();
        let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
        crate::callback_unwind::to_stack(&mut ctx, sp).unwrap();
        assert!(ctx.kernel.timed_send.callbacks.is_empty());
        assert!(ctx.kernel.notify_message_frames.is_empty());
        ctx.kernel.current_thread = 0;
        ctx.thunk = &sender;
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(0), Some(995));
        assert!(ctx.kernel.wait_deadlines.is_empty());
    }
    #[test]
    fn combined_waits_share_mask_policy_without_waking_ordinary_object_waits() {
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        let event = 0xdeade010;
        kernel.events.insert(
            event,
            pocket_kernel::EventObject {
                manual_reset: true,
                signalled: false,
            },
        );
        let t = &mut kernel.threads[0];
        t.parked_in_pump = true;
        t.parked_wait_handles = vec![event];
        t.worker_regs[15] = 0x70000000;
        t.worker_regs[13] = 0x9000;
        kernel.posted_messages.push_back((0x111, 0x100, 0, 0));
        assert!(!worker_is_ready(
            &kernel,
            0,
            &kernel.threads[0],
            monotonic_ms()
        ));
        kernel.timed_send.masks.insert((1, 0x70000000, 0x9000), 1);
        assert!(worker_is_ready(
            &kernel,
            0,
            &kernel.threads[0],
            monotonic_ms()
        ));
        kernel.threads[0].parked_wait_all = true;
        assert!(!worker_is_ready(
            &kernel,
            0,
            &kernel.threads[0],
            monotonic_ms()
        ));
        kernel.events.get_mut(&event).unwrap().signalled = true;
        assert!(worker_is_ready(
            &kernel,
            0,
            &kernel.threads[0],
            monotonic_ms()
        ));
        assert!(kernel.events.get(&event).unwrap().signalled);
        assert_eq!(kernel.posted_messages.len(), 1);
        kernel.timed_send.masks.insert((1, 0x70000000, 0x9000), 4);
        assert!(!worker_is_ready(
            &kernel,
            0,
            &kernel.threads[0],
            monotonic_ms()
        ));
    }
    #[test]
    fn queued_pointer_wake_uses_the_recipient_capture_not_the_inspecting_thread() {
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel.controls.pointer_capture.insert(1, 0x111);
        kernel
            .pending_input
            .push_back(InputEvent::PointerMove { x: 200, y: 200 });
        assert_eq!(kernel.current_thread, 0);
        assert!(queued_message_ready(&kernel, 1, 2, monotonic_ms()));
        assert_eq!(kernel.pending_input.len(), 1);
    }
    #[test]
    fn exited_primary_thread_is_not_a_live_window_recipient() {
        let mut cpu = super::super::tests::scanf_cpu();
        let mut kernel = super::super::tests::fresh_kernel();
        windows(&mut kernel);
        kernel.window_threads.insert(0x111, 0);
        kernel.current_thread = 1;
        kernel.main_thread.exit_code = Some(0);
        let thunk = super::super::tests::dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        args(&mut ctx, &[0x111, 0x7f, 0, 0, 0, 10000, 0x1800]);
        assert_eq!(send(&mut ctx).unwrap(), DispatchOutcome::ReturnedR0(0));
        assert_eq!(ctx.kernel.recorded_error(1), Some(1400));
        assert!(ctx.kernel.timed_send.pending.is_empty());
        assert!(ctx.kernel.wait_deadlines.is_empty());
    }
}
