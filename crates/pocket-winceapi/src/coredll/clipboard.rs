//! Guest clipboard data is device-wide; returned global-memory blocks are CPU-local.
use super::*;
use pocket_kernel::clipboard::{Data, Entry, MAX_BYTES};
const UNICODE: u32 = 13;

fn denied(ctx: &mut CallCtx<'_>, code: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, code);
    Ok(DispatchOutcome::ReturnedR0(0))
}
pub(super) fn busy(ctx: &CallCtx<'_>) -> Result<bool, KernelError> {
    ctx.kernel.object_handles.with_clipboard(|c, _| c.is_open())
}
fn retire(ctx: &mut CallCtx<'_>) -> Result<(), KernelError> {
    let stale = ctx.kernel.object_handles.with_clipboard(|c, _| {
        ctx.kernel
            .clipboard
            .entries
            .iter()
            .filter_map(|(&format, e)| {
                (c.source_revision(format) != Some((e.source, e.revision))
                    || !ctx.kernel.heap.owns_global_block(e.pointer))
                .then_some(format)
            })
            .collect::<Vec<_>>()
    })?;
    for format in stale {
        if let Some(entry) = ctx.kernel.clipboard.entries.remove(&format) {
            if ctx.kernel.heap.owns_global_block(entry.pointer) {
                ctx.kernel.heap.free(entry.pointer);
            }
        }
    }
    Ok(())
}
pub(super) fn open_clipboard(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if hwnd != 0 && !window_exists(ctx.kernel, hwnd) {
        return denied(ctx, 1400);
    }
    let thread = ctx.kernel.current_thread;
    match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.open(pid, thread, hwnd))?
    {
        Ok(()) => {
            retire(ctx)?;
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        Err(error) => denied(ctx, error),
    }
}
pub(super) fn close_clipboard(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thread = ctx.kernel.current_thread;
    match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.close(pid, thread))?
    {
        Ok(()) => {
            retire(ctx)?;
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        Err(error) => denied(ctx, error),
    }
}
pub(super) fn empty_clipboard(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let thread = ctx.kernel.current_thread;
    match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.empty(pid, thread))?
    {
        Ok(()) => {
            retire(ctx)?;
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        Err(error) => denied(ctx, error),
    }
}
pub(super) fn is_clipboard_format_available(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let format = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        ctx.kernel
            .object_handles
            .with_clipboard(|c, _| c.source_revision(format).is_some())?,
    )))
}
fn decode(data: &Data) -> String {
    if data.format == UNICODE {
        let units: Vec<_> = data
            .bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .take_while(|v| *v != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let end = data
            .bytes
            .iter()
            .position(|b| *b == 0)
            .unwrap_or(data.bytes.len());
        crate::crt_ansi::decode(&data.bytes[..end])
    }
}
pub(super) fn text(ctx: &mut CallCtx<'_>) -> Result<Option<String>, KernelError> {
    Ok(ctx
        .kernel
        .object_handles
        .with_clipboard(|c, _| c.peek(UNICODE))?
        .map(|data| decode(&data)))
}
fn allocate(ctx: &mut CallCtx<'_>, bytes: &[u8]) -> Result<u32, KernelError> {
    let size = u32::try_from(bytes.len())
        .map_err(|_| KernelError::Dispatch("clipboard extent overflow".into()))?;
    let DispatchOutcome::ReturnedR0(pointer) = do_alloc(ctx, size)? else {
        unreachable!()
    };
    if pointer == 0 {
        set_thread_error(ctx, 8);
        return Ok(0);
    }
    if let Err(error) = ctx.cpu.write_mem(pointer, bytes) {
        ctx.kernel.heap.free(pointer);
        return Err(error.into());
    }
    Ok(pointer)
}
pub(super) fn get_clipboard_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    get(ctx, false)
}
pub(super) fn get_clipboard_data_alloc(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    get(ctx, true)
}
fn get(ctx: &mut CallCtx<'_>, owned: bool) -> Result<DispatchOutcome, KernelError> {
    let format = ctx.arg_u32(0)?;
    if !(1..=0xffff).contains(&format) {
        return denied(ctx, 87);
    }
    let thread = ctx.kernel.current_thread;
    let data = match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.get(pid, thread, format))?
    {
        Ok(Some(data)) => data,
        Ok(None) => return denied(ctx, 0),
        Err(error) => return denied(ctx, error),
    };
    retire(ctx)?;
    if !owned {
        if let Some(entry) = ctx.kernel.clipboard.entries.get(&format) {
            return Ok(DispatchOutcome::ReturnedR0(entry.pointer));
        }
    }
    let converted;
    let bytes = if data.format == format {
        data.bytes.as_ref()
    } else {
        let text = decode(&data);
        converted = if format == UNICODE {
            text.encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        } else {
            let mut bytes = crate::crt_ansi::encode(&text);
            bytes.push(0);
            bytes
        };
        converted.as_slice()
    };
    let pointer = allocate(ctx, bytes)?;
    if pointer != 0 && !owned {
        ctx.kernel.clipboard.entries.insert(
            format,
            Entry {
                source: data.format,
                revision: data.revision,
                pointer,
            },
        );
    }
    Ok(DispatchOutcome::ReturnedR0(pointer))
}
pub(super) fn set_clipboard_data(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (format, pointer) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    if !(1..=0xffff).contains(&format) {
        return denied(ctx, 87);
    }
    if pointer == 0 || matches!(format, 2 | 3 | 9 | 14) {
        return denied(ctx, 50);
    }
    if !ctx.kernel.heap.owns_global_block(pointer)
        || ctx.kernel.window_aux.owns(pointer)
        || ctx.kernel.controls.owns_updown_scratch(pointer)
        || ctx.kernel.controls.owns_common_scratch(pointer)
        || ctx
            .kernel
            .clipboard
            .entries
            .iter()
            .any(|(f, e)| *f != format && e.pointer == pointer)
    {
        return denied(ctx, 87);
    }
    let size = ctx.kernel.heap.msize(pointer).unwrap();
    if size as usize > MAX_BYTES {
        return denied(ctx, 8);
    }
    match ctx.cpu.check_guest_access(pointer, size, Prot::READ) {
        Ok(()) => {}
        Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
        Err(_) => return denied(ctx, 998),
    }
    let bytes = ctx.cpu.read_mem(pointer, size)?;
    let thread = ctx.kernel.current_thread;
    let revision = match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.set(pid, thread, format, bytes))?
    {
        Ok(revision) => revision,
        Err(error) => return denied(ctx, error),
    };
    if let Some(old) = ctx.kernel.clipboard.entries.insert(
        format,
        Entry {
            source: format,
            revision,
            pointer,
        },
    ) {
        if old.pointer != pointer && ctx.kernel.heap.owns_global_block(old.pointer) {
            ctx.kernel.heap.free(old.pointer);
        }
    }
    retire(ctx)?;
    Ok(DispatchOutcome::ReturnedR0(pointer))
}
pub(super) fn copy_text(
    ctx: &mut CallCtx<'_>,
    owner: u32,
    text: &str,
) -> Result<bool, KernelError> {
    if busy(ctx)? {
        return Ok(false);
    }
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    if bytes.len() > MAX_BYTES {
        set_thread_error(ctx, 8);
        return Ok(false);
    }
    let pointer = allocate(ctx, &bytes)?;
    if pointer == 0 {
        return Ok(false);
    }
    let published = ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.replace_text(pid, owner, bytes));
    let revision = match published {
        Ok(Ok(revision)) => revision,
        Ok(Err(error)) => {
            ctx.kernel.heap.free(pointer);
            set_thread_error(ctx, error);
            return Ok(false);
        }
        Err(error) => {
            ctx.kernel.heap.free(pointer);
            return Err(error);
        }
    };
    // Publish local ownership before retirement, so even a poisoned domain cannot leak the block.
    let old = std::mem::take(&mut ctx.kernel.clipboard.entries);
    for entry in old.into_values() {
        ctx.kernel.heap.free(entry.pointer);
    }
    ctx.kernel.clipboard.entries.insert(
        UNICODE,
        Entry {
            source: UNICODE,
            revision,
            pointer,
        },
    );
    Ok(true)
}
pub(super) fn enumerate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let previous = ctx.arg_u32(0)?;
    let thread = ctx.kernel.current_thread;
    match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, pid| c.next(pid, thread, previous))?
    {
        Ok(format) => {
            set_thread_error(ctx, 0);
            Ok(DispatchOutcome::ReturnedR0(format))
        }
        Err(error) => denied(ctx, error),
    }
}
pub(super) fn count(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.object_handles.with_clipboard(|c, _| c.count())?,
    ))
}
pub(super) fn owner(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel.object_handles.with_clipboard(|c, _| c.owner())?,
    ))
}
pub(super) fn register_format(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return denied(ctx, 87);
    }
    let name = String::from_utf16_lossy(&read_wstr(ctx, pointer, 256)?);
    match ctx
        .kernel
        .object_handles
        .with_clipboard(|c, _| c.register(&name))?
    {
        Ok(format) => Ok(DispatchOutcome::ReturnedR0(format)),
        Err(error) => denied(ctx, error),
    }
}

#[cfg(test)]
#[path = "clipboard/tests.rs"]
mod tests;
