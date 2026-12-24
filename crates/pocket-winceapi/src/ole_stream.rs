//! CE Explorer saves folder state through SHLWAPI's IStream helpers. Returning
//! S_OK without an object from CreateStreamOnHGlobal makes the native shell
//! dereference NULL on its next Write. Storage and references belong to a process.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{
    com::{Backing, Stream, MAX_OBJECTS},
    DispatchOutcome, KernelError,
};

const INVALID: u32 = 0x8007_0057;
const POINTER: u32 = 0x8003_0009;
const NO_MEMORY: u32 = 0x8007_000e;
const FULL: u32 = 0x8003_0070;
const METHODS: [&str; 14] = [
    "stream_query",
    "stream_add_ref",
    "stream_release",
    "stream_read",
    "stream_write",
    "stream_seek",
    "stream_set_size",
    "stream_copy_to",
    "stream_commit",
    "stream_revert",
    "stream_lock",
    "stream_unlock",
    "stream_stat",
    "stream_clone",
];

pub(crate) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("ole32.dll", "CreateStreamOnHGlobal", create);
    d.register_handler("ole32.dll", "GetHGlobalFromStream", get_handle);
    for name in METHODS {
        d.register_handler("ole32.dll", name, dispatch);
    }
}

fn ret(value: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(value))
}
fn access(ctx: &mut CallCtx<'_>, p: u32, size: u32, prot: Prot) -> Result<bool, KernelError> {
    crate::native_com::access(ctx, p, size, prot)
}
fn count_output(ctx: &mut CallCtx<'_>, p: u32, size: u32) -> Result<bool, KernelError> {
    if p == 0 {
        return Ok(true);
    }
    if !access(ctx, p, size, Prot::WRITE)? {
        return Ok(false);
    }
    ctx.cpu.write_mem(p, &vec![0; size as usize])?;
    Ok(true)
}
fn object(ctx: &mut CallCtx<'_>, backing: u64, position: u64) -> Result<Option<u32>, KernelError> {
    if ctx.kernel.com.streams.objects.len() >= MAX_OBJECTS {
        return Ok(None);
    }
    let Some(this) = crate::native_com::object(ctx, &METHODS)? else {
        return Ok(None);
    };
    ctx.kernel.com.streams.objects.insert(
        this,
        Stream {
            refs: 1,
            backing,
            position,
        },
    );
    ctx.kernel
        .com
        .streams
        .backings
        .get_mut(&backing)
        .unwrap()
        .streams += 1;
    Ok(Some(this))
}

fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(2)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        return ret(INVALID);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if ctx.kernel.com.streams.objects.len() >= MAX_OBJECTS
        || ctx.kernel.com.streams.backings.len() >= MAX_OBJECTS
    {
        return ret(NO_MEMORY);
    }
    let supplied = ctx.arg_u32(0)?;
    if supplied != 0
        && (ctx.kernel.owns_system_block(supplied) || !ctx.kernel.heap.owns_global_block(supplied))
    {
        return ret(INVALID);
    }
    let delete_on_release = ctx.arg_u32(1)? != 0;
    let size = if supplied != 0 {
        let Some(size) = ctx.kernel.heap.msize(supplied) else {
            return ret(INVALID);
        };
        if !access(ctx, supplied, size, Prot::READ | Prot::WRITE)? {
            return ret(INVALID);
        }
        size
    } else {
        0
    };
    let handle = if supplied != 0 {
        supplied
    } else {
        let DispatchOutcome::ReturnedR0(value) = crate::coredll::do_alloc(ctx, 0)? else {
            return ret(NO_MEMORY);
        };
        if value == 0 {
            return ret(NO_MEMORY);
        }
        value
    };
    let Some(id) = ctx.kernel.com.streams.next_id.checked_add(1) else {
        if supplied == 0 {
            ctx.kernel.heap.free(handle);
        }
        return ret(NO_MEMORY);
    };
    ctx.kernel.com.streams.next_id = id;
    ctx.kernel.com.streams.backings.insert(
        id,
        Backing {
            handle,
            capacity: size,
            length: size,
            streams: 0,
            delete_on_release,
        },
    );
    match object(ctx, id, 0) {
        Ok(Some(this)) => {
            if let Err(error) = ctx.cpu.write_mem(out, &this.to_le_bytes()) {
                ctx.kernel.com.streams.objects.remove(&this);
                ctx.kernel.com.streams.backings.remove(&id);
                ctx.kernel.heap.free(this);
                if supplied == 0 {
                    ctx.kernel.heap.free(handle);
                }
                return Err(error.into());
            }
            ret(0)
        }
        result => {
            ctx.kernel.com.streams.backings.remove(&id);
            if supplied == 0 {
                ctx.kernel.heap.free(handle);
            }
            match result {
                Err(error) => Err(error),
                _ => ret(NO_MEMORY),
            }
        }
    }
}

fn get_handle(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        return ret(INVALID);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    let this = ctx.arg_u32(0)?;
    let Some(stream) = ctx.kernel.com.streams.objects.get(&this).copied() else {
        return ret(INVALID);
    };
    let handle = ctx.kernel.com.streams.backings[&stream.backing].handle;
    ctx.cpu.write_mem(out, &handle.to_le_bytes())?;
    ret(0)
}

fn resize(ctx: &mut CallCtx<'_>, id: u64, length: u32) -> Result<bool, KernelError> {
    let old = ctx.kernel.com.streams.backings[&id];
    if ctx.kernel.heap.msize(old.handle).is_none() {
        return Ok(false);
    }
    let handle = if length > old.capacity {
        let DispatchOutcome::ReturnedR0(new_handle) = crate::coredll::do_alloc(ctx, length)? else {
            return Ok(false);
        };
        if new_handle == 0 {
            return Ok(false);
        }
        let result = (|| {
            ctx.cpu.write_mem(new_handle, &vec![0; length as usize])?;
            let bytes = ctx.cpu.read_mem(old.handle, old.length)?;
            ctx.cpu.write_mem(new_handle, &bytes)
        })();
        if let Err(error) = result {
            ctx.kernel.heap.free(new_handle);
            return Err(error.into());
        }
        ctx.kernel.heap.free(old.handle);
        new_handle
    } else {
        if length > old.length {
            ctx.cpu.write_mem(
                old.handle + old.length,
                &vec![0; (length - old.length) as usize],
            )?;
        }
        old.handle
    };
    let storage = ctx.kernel.com.streams.backings.get_mut(&id).unwrap();
    storage.handle = handle;
    storage.capacity = old.capacity.max(length);
    storage.length = length;
    Ok(true)
}

fn write(ctx: &mut CallCtx<'_>, this: u32, bytes: &[u8]) -> Result<Option<u32>, KernelError> {
    let stream = ctx.kernel.com.streams.objects[&this];
    let Some(end) = stream
        .position
        .checked_add(bytes.len() as u64)
        .and_then(|v| u32::try_from(v).ok())
    else {
        return Ok(None);
    };
    if !bytes.is_empty() {
        let current = ctx.kernel.com.streams.backings[&stream.backing].length;
        if end > current && !resize(ctx, stream.backing, end)? {
            return Ok(None);
        }
        let storage = ctx.kernel.com.streams.backings[&stream.backing];
        ctx.cpu
            .write_mem(storage.handle + stream.position as u32, bytes)?;
        ctx.kernel
            .com
            .streams
            .objects
            .get_mut(&this)
            .unwrap()
            .position = end as u64;
    }
    Ok(Some(bytes.len() as u32))
}

fn dispose_object(ctx: &mut CallCtx<'_>, this: u32) {
    let stream = ctx.kernel.com.streams.objects[&this];
    ctx.kernel.com.streams.objects.remove(&this);
    ctx.kernel.heap.free(this);
    let state = ctx
        .kernel
        .com
        .streams
        .backings
        .get_mut(&stream.backing)
        .unwrap();
    state.streams -= 1;
    if state.streams == 0 {
        let state = ctx
            .kernel
            .com
            .streams
            .backings
            .remove(&stream.backing)
            .unwrap();
        if state.delete_on_release {
            ctx.kernel.heap.free(state.handle);
        }
    }
}

/// Read and CopyTo share a bounded view of the backing. Moving the source
/// cursor is deferred until the destination has accepted the data.
fn readable_bytes(length: u32, position: u64, count: u64) -> u32 {
    u64::from(length).saturating_sub(position).min(count) as u32
}
fn peek(
    ctx: &mut CallCtx<'_>,
    stream: Stream,
    storage: Backing,
    count: u64,
) -> Result<Vec<u8>, KernelError> {
    let amount = readable_bytes(storage.length, stream.position, count);
    if amount == 0 {
        return Ok(Vec::new());
    }
    Ok(ctx
        .cpu
        .read_mem(storage.handle + stream.position as u32, amount)?)
}
fn advance(ctx: &mut CallCtx<'_>, this: u32, amount: u32) {
    ctx.kernel
        .com
        .streams
        .objects
        .get_mut(&this)
        .unwrap()
        .position += amount as u64;
}
fn transfer(
    ctx: &mut CallCtx<'_>,
    this: u32,
    stream: Stream,
    storage: Backing,
) -> Result<DispatchOutcome, KernelError> {
    let buf = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    if !count_output(ctx, out, 4)? {
        return ret(POINTER);
    }
    let reading = crate::import_name(ctx.thunk) == "stream_read";
    if count != 0
        && !access(
            ctx,
            buf,
            count,
            if reading { Prot::WRITE } else { Prot::READ },
        )?
    {
        return ret(POINTER);
    }
    let amount = if reading {
        let bytes = peek(ctx, stream, storage, u64::from(count))?;
        let amount = bytes.len() as u32;
        if amount != 0 {
            ctx.cpu.write_mem(buf, &bytes)?;
            advance(ctx, this, amount);
        }
        amount
    } else {
        let bytes = if count == 0 {
            Vec::new()
        } else {
            ctx.cpu.read_mem(buf, count)?
        };
        let Some(amount) = write(ctx, this, &bytes)? else {
            return ret(FULL);
        };
        amount
    };
    if out != 0 {
        ctx.cpu.write_mem(out, &amount.to_le_bytes())?;
    }
    ret(u32::from(reading && amount < count))
}

fn copy_to(
    ctx: &mut CallCtx<'_>,
    this: u32,
    stream: Stream,
    storage: Backing,
) -> Result<DispatchOutcome, KernelError> {
    let destination = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)? as u64 | ((ctx.arg_u32(3)? as u64) << 32);
    let read_out = ctx.arg_u32(4)?;
    let written_out = ctx.arg_u32(5)?;
    if !count_output(ctx, read_out, 8)? || !count_output(ctx, written_out, 8)? {
        return ret(POINTER);
    }
    if !ctx.kernel.com.streams.objects.contains_key(&destination) {
        return ret(0x8000_4001);
    }
    if destination == this {
        return ret(INVALID);
    }
    let bytes = peek(ctx, stream, storage, count)?;
    let amount = bytes.len() as u32;
    let Some(written) = write(ctx, destination, &bytes)? else {
        return ret(FULL);
    };
    advance(ctx, this, amount);
    for (out, value) in [(read_out, amount), (written_out, written)] {
        if out != 0 {
            ctx.cpu.write_mem(out, &(value as u64).to_le_bytes())?;
        }
    }
    ret(u32::from((amount as u64) < count))
}
fn dispatch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let Some(stream) = ctx.kernel.com.streams.objects.get(&this).copied() else {
        return ret(INVALID);
    };
    let storage = ctx.kernel.com.streams.backings[&stream.backing];
    let thunk = ctx.thunk;
    match crate::import_name(thunk).as_ref() {
        "stream_query" => {
            let Some((out, bytes)) = crate::native_com::query_arguments(ctx)? else {
                return ret(INVALID);
            };
            let unknown = crate::native_com::IID_UNKNOWN;
            let mut istream = unknown;
            istream[0] = 0x0c;
            let sequential = [
                0x30, 0x3a, 0x73, 0x0c, 0x1c, 0x2a, 0xce, 0x11, 0xad, 0xe5, 0, 0xaa, 0, 0x44, 0x77,
                0x3d,
            ];
            if bytes != unknown && bytes != istream && bytes != sequential {
                return ret(0x8000_4002);
            }
            ctx.kernel.com.streams.objects.get_mut(&this).unwrap().refs =
                match stream.refs.checked_add(1) {
                    Some(n) => n,
                    None => return ret(NO_MEMORY),
                };
            ctx.cpu.write_mem(out, &this.to_le_bytes())?;
            ret(0)
        }
        "stream_add_ref" => {
            let state = ctx.kernel.com.streams.objects.get_mut(&this).unwrap();
            state.refs = match state.refs.checked_add(1) {
                Some(n) => n,
                None => return ret(NO_MEMORY),
            };
            ret(state.refs)
        }
        "stream_release" => {
            if stream.refs > 1 {
                ctx.kernel.com.streams.objects.get_mut(&this).unwrap().refs -= 1;
                return ret(stream.refs - 1);
            }
            dispose_object(ctx, this);
            ret(0)
        }
        "stream_read" | "stream_write" => transfer(ctx, this, stream, storage),
        "stream_seek" => {
            // CE's MSVC ABI passes LARGE_INTEGER as two consecutive DWORDs.
            let delta = (ctx.arg_u32(1)? as u64 | ((ctx.arg_u32(2)? as u64) << 32)) as i64;
            let origin = ctx.arg_u32(3)?;
            let out = ctx.arg_u32(4)?;
            if out != 0 && !access(ctx, out, 8, Prot::WRITE)? {
                return ret(POINTER);
            }
            let base = match origin {
                0 => 0,
                1 => stream.position,
                2 => storage.length as u64,
                _ => return ret(INVALID),
            };
            let next = base as i128 + delta as i128;
            let Ok(next) = u64::try_from(next) else {
                return ret(0x8003_0019);
            };
            ctx.kernel
                .com
                .streams
                .objects
                .get_mut(&this)
                .unwrap()
                .position = next;
            if out != 0 {
                ctx.cpu.write_mem(out, &next.to_le_bytes())?;
            }
            ret(0)
        }
        "stream_set_size" => {
            if ctx.arg_u32(2)? != 0 {
                return ret(FULL);
            }
            let length = ctx.arg_u32(1)?;
            ret(if resize(ctx, stream.backing, length)? {
                0
            } else {
                FULL
            })
        }
        "stream_copy_to" => copy_to(ctx, this, stream, storage),
        // These streams are direct, not transacted: Commit has no deferred data
        // to flush and Revert cannot roll bytes back (the documented contract).
        "stream_commit" | "stream_revert" => ret(0),
        "stream_lock" | "stream_unlock" => ret(0x8003_0001),
        "stream_stat" => {
            let out = ctx.arg_u32(1)?;
            if !access(ctx, out, 72, Prot::WRITE)? {
                return ret(POINTER);
            }
            if ctx.arg_u32(2)? > 1 {
                return ret(INVALID);
            }
            let mut stat = [0; 72];
            stat[4..8].copy_from_slice(&2u32.to_le_bytes());
            stat[8..16].copy_from_slice(&(storage.length as u64).to_le_bytes());
            stat[40..44].copy_from_slice(&2u32.to_le_bytes());
            ctx.cpu.write_mem(out, &stat)?;
            ret(0)
        }
        "stream_clone" => {
            let out = ctx.arg_u32(1)?;
            if !access(ctx, out, 4, Prot::WRITE)? {
                return ret(INVALID);
            }
            ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            let Some(clone) = object(ctx, stream.backing, stream.position)? else {
                return ret(NO_MEMORY);
            };
            if let Err(error) = ctx.cpu.write_mem(out, &clone.to_le_bytes()) {
                dispose_object(ctx, clone);
                return Err(error.into());
            }
            ret(0)
        }
        _ => ret(0x8000_4001),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn explorer_state_streams_share_storage_but_not_seek_positions_or_reference_counts() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        kernel.dynamic_exports.insert(
            pocket_kernel::OLE32_MODULE_HANDLE,
            METHODS
                .iter()
                .enumerate()
                .map(|(i, name)| (name.to_string(), 0x6000 + i as u32 * 32))
                .collect(),
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "CreateStreamOnHGlobal",
                &[0, 1, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let stream = cpu.read_u32_le(0x1000).unwrap();
        let table = cpu.read_u32_le(stream).unwrap();
        assert_eq!(cpu.read_u32_le(table + 12).unwrap(), 0x6060);
        cpu.write_mem(0x1100, b"folder-state").unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_write",
                &[stream, 0x1100, 12, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 12);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_seek",
                &[stream, 0, 0, 0, 0x1208]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_clone",
                &[stream, 0x1004]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let clone = cpu.read_u32_le(0x1004).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_read",
                &[clone, 0x1300, 20, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x1300, 12).unwrap(), b"folder-state");
        assert_eq!(kernel.com.streams.objects[&stream].position, 0);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_release",
                &[stream]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let backing = kernel.com.streams.objects[&clone].backing;
        let handle = kernel.com.streams.backings[&backing].handle;
        assert_eq!(kernel.heap.msize(handle), Some(12));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_release",
                &[clone]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.com.streams.objects.is_empty());
        assert!(kernel.com.streams.backings.is_empty());
        assert_eq!(kernel.heap.msize(handle), None);
    }

    #[test]
    fn stream_invalid_inputs_clear_outputs_and_preserve_callers_storage() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        kernel.dynamic_exports.insert(
            pocket_kernel::OLE32_MODULE_HANDLE,
            METHODS
                .iter()
                .enumerate()
                .map(|(i, name)| (name.to_string(), 0x6000 + i as u32 * 32))
                .collect(),
        );
        cpu.write_mem(0x1000, &0xdeadbeefu32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "CreateStreamOnHGlobal",
                &[0x2000, 1, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 0);
        let cpp = kernel.heap.alloc_cpp(4).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "CreateStreamOnHGlobal",
                &[cpp, 1, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(kernel.heap.msize(cpp), Some(4));
        kernel.heap.free(cpp);
        let handle = kernel.heap.alloc(4).unwrap();
        cpu.write_mem(handle, b"data").unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "CreateStreamOnHGlobal",
                &[handle, 0, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let stream = cpu.read_u32_le(0x1000).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_seek",
                &[stream, u32::MAX, u32::MAX, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(0x80030019)
        );
        assert_eq!(kernel.com.streams.objects[&stream].position, 0);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_set_size",
                &[stream, u32::MAX, 0]
            ),
            DispatchOutcome::ReturnedR0(FULL)
        );
        assert_eq!(cpu.read_mem(handle, 4).unwrap(), b"data");
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "stream_release",
                &[stream]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.heap.msize(handle), Some(4));
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ole32.dll",
                "GetHGlobalFromStream",
                &[stream, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(INVALID)
        );
        assert_eq!(cpu.read_u32_le(0x1000).unwrap(), 0);
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;
    #[test]
    fn stream_bounds_are_checked_before_narrowing_to_ce_addresses() {
        assert_eq!(readable_bytes(12, 4, 3), 3);
        assert_eq!(readable_bytes(12, 4, u64::MAX), 8);
        assert_eq!(readable_bytes(12, 12, 100), 0);
        assert_eq!(readable_bytes(12, u64::MAX, 1), 0);
        assert_eq!(readable_bytes(u32::MAX, 0, u64::MAX), u32::MAX);
    }
}
