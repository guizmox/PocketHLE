//! Bind contexts retain actual IUnknown references. Publication follows AddRef;
//! reentrant mutation is detected before committing the replacement.
use crate::{native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{
    com::{BindContext, MAX_OBJECTS},
    DispatchOutcome, KernelError,
};
const INVALID: u32 = 0x80070057;
const MEMORY: u32 = 0x8007000e;
const UNEXPECTED: u32 = 0x8000ffff;
const METHODS: [&str; 13] = [
    "bind_query",
    "bind_add_ref",
    "bind_release",
    "bind_register_bound",
    "bind_revoke_bound",
    "bind_release_bound",
    "bind_set_options",
    "bind_get_options",
    "bind_get_rot",
    "bind_register_param",
    "bind_get_param",
    "bind_enum_params",
    "bind_revoke_param",
];
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("ole32.dll", "CreateBindCtx", create);
    for name in METHODS {
        d.register_handler("ole32.dll", name, dispatch);
    }
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(INVALID);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if ctx.arg_u32(0)? != 0 {
        return ret(INVALID);
    }
    if ctx.kernel.com.bindings.objects.len() >= MAX_OBJECTS {
        return ret(MEMORY);
    }
    let Some(id) = ctx.kernel.com.bindings.next_id.checked_add(1) else {
        return ret(MEMORY);
    };
    let Some(object) = com::object(ctx, &METHODS)? else {
        return ret(MEMORY);
    };
    if let Err(e) = ctx.cpu.write_mem(out, &object.to_le_bytes()) {
        ctx.kernel.heap.free(object);
        return Err(e.into());
    }
    ctx.kernel.com.bindings.next_id = id;
    ctx.kernel.com.bindings.objects.insert(
        object,
        BindContext {
            refs: 1,
            generation: id,
            revision: 0,
            options: [32, 0, 2, 0, 0, 5, 0x409, 0],
            bound: Vec::new(),
            params: Default::default(),
        },
    );
    ret(0)
}
fn key(ctx: &mut CallCtx<'_>, p: u32) -> Result<Option<String>, KernelError> {
    let mut words = Vec::new();
    for i in 0..32768u32 {
        let Some(address) = i.checked_mul(2).and_then(|i| p.checked_add(i)) else {
            return Ok(None);
        };
        if !com::access(ctx, address, 2, Prot::READ)? {
            return Ok(None);
        }
        let word = u16::from_le_bytes(ctx.cpu.read_mem(address, 2)?.try_into().unwrap());
        if word == 0 {
            return Ok(String::from_utf16(&words).ok().filter(|s| s.len() <= 65536));
        }
        words.push(word);
    }
    Ok(None)
}
fn release(
    ctx: &mut CallCtx<'_>,
    f: crate::guest_callbacks::Frame,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    f.set(ctx, 7, code)?;
    if !com::scope(ctx, &f)?.references.is_empty() {
        return com::release_one(ctx, &f, 0, 3);
    }
    com::finish(ctx, f, code)
}
fn dispatch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        return resume(ctx);
    }
    let this = ctx.arg_u32(0)?;
    let Some(state) = ctx.kernel.com.bindings.objects.get(&this).cloned() else {
        return ret(UNEXPECTED);
    };
    let thunk = ctx.thunk;
    match crate::import_name(thunk).as_ref() {
        "bind_query" => {
            let iid = ctx.arg_u32(1)?;
            let out = ctx.arg_u32(2)?;
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(INVALID);
            }
            ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            if !com::access(ctx, iid, 16, Prot::READ)? {
                return ret(INVALID);
            }
            let bytes = ctx.cpu.read_mem(iid, 16)?;
            let unknown = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
            let mut bind = unknown;
            bind[0] = 0x0e;
            if bytes != unknown && bytes != bind {
                return ret(0x80004002);
            }
            let Some(refs) = state.refs.checked_add(1) else {
                return ret(MEMORY);
            };
            ctx.cpu.write_mem(out, &this.to_le_bytes())?;
            ctx.kernel.com.bindings.objects.get_mut(&this).unwrap().refs = refs;
            ret(0)
        }
        "bind_add_ref" => {
            let Some(refs) = state.refs.checked_add(1) else {
                return ret(MEMORY);
            };
            ctx.kernel.com.bindings.objects.get_mut(&this).unwrap().refs = refs;
            ret(refs)
        }
        "bind_set_options" | "bind_get_options" => {
            let p = ctx.arg_u32(1)?;
            if !com::access(ctx, p, 4, Prot::READ)? {
                return ret(INVALID);
            }
            let size = ctx.cpu.read_u32_le(p)?;
            if !(16..=32).contains(&size) || size % 4 != 0 {
                return ret(INVALID);
            }
            if crate::import_name(ctx.thunk) == "bind_set_options" {
                if !com::access(ctx, p, size, Prot::READ)? {
                    return ret(INVALID);
                }
                let bytes = ctx.cpu.read_mem(p, size)?;
                let b = ctx.kernel.com.bindings.objects.get_mut(&this).unwrap();
                for (i, w) in bytes.chunks_exact(4).enumerate().skip(1) {
                    b.options[i] = u32::from_le_bytes(w.try_into().unwrap());
                }
            } else {
                if !com::access(ctx, p, size, Prot::WRITE)? {
                    return ret(INVALID);
                }
                let mut options = state.options;
                options[0] = size;
                ctx.cpu.write_mem(
                    p,
                    &options
                        .into_iter()
                        .take(size as usize / 4)
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )?;
            }
            ret(0)
        }
        "bind_get_rot" | "bind_enum_params" => {
            let out = ctx.arg_u32(1)?;
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(INVALID);
            }
            ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            ret(0x80004001)
        }
        _ => change(ctx, this, state),
    }
}
fn change(
    ctx: &mut CallCtx<'_>,
    this: u32,
    state: BindContext,
) -> Result<DispatchOutcome, KernelError> {
    let operation = match crate::import_name(ctx.thunk).as_ref() {
        "bind_register_bound" => 1,
        "bind_register_param" => 2,
        "bind_get_param" => 3,
        "bind_revoke_bound" => 4,
        "bind_revoke_param" => 5,
        "bind_release_bound" => 6,
        "bind_release" => 7,
        _ => return ret(UNEXPECTED),
    };
    if operation == 7 && state.refs > 1 {
        ctx.kernel.com.bindings.objects.get_mut(&this).unwrap().refs -= 1;
        return ret(state.refs - 1);
    }
    let key = if matches!(operation, 2 | 3 | 5) {
        let p = ctx.arg_u32(1)?;
        let Some(k) = key(ctx, p)? else {
            return ret(INVALID);
        };
        k
    } else {
        String::new()
    };
    let object = match operation {
        1 | 4 => ctx.arg_u32(1)?,
        2 => ctx.arg_u32(2)?,
        3 | 5 => match state.params.get(&key) {
            Some(p) => *p,
            None => return ret(0x80004005),
        },
        _ => 0,
    };
    if operation == 4 && !state.bound.contains(&object) {
        return ret(0x800401e9);
    }
    if matches!(operation, 1 | 2) && state.bound.len() + state.params.len() >= 128 {
        return ret(MEMORY);
    }
    let output = if operation == 3 {
        let p = ctx.arg_u32(2)?;
        if !com::access(ctx, p, 4, Prot::WRITE)? {
            return ret(INVALID);
        }
        ctx.cpu.write_mem(p, &0u32.to_le_bytes())?;
        p
    } else {
        0
    };
    let add = if matches!(operation, 1..=3) {
        let Some(target) = com::method(ctx, object, 1)? else {
            return ret(INVALID);
        };
        Some(target)
    } else {
        None
    };
    if object != 0 && com::method(ctx, object, 2)?.is_none() {
        return ret(INVALID);
    }
    if state.revision == u32::MAX {
        return ret(MEMORY);
    }
    let bytes: Vec<_> = key
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let Some((f, temp)) = com::begin(ctx, 20 + bytes.len() as u32)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, this)?;
    f.set(ctx, 1, state.generation)?;
    f.set(ctx, 2, state.revision)?;
    f.set(ctx, 3, operation)?;
    f.set(ctx, 4, object)?;
    f.set(ctx, 5, output)?;
    f.set(ctx, 6, temp)?;
    ctx.cpu.write_mem(temp + 20, &bytes)?;
    if let Some(target) = add {
        // COM methods must balance AddRef even if guest code takes a nonlocal
        // exit during the call. The lease is retired before each real Release.
        com::own(ctx, &f, object)?;
        return f.call_args(ctx, 1, target, &[object]);
    }
    commit(ctx, f)
}
fn commit(
    ctx: &mut CallCtx<'_>,
    f: crate::guest_callbacks::Frame,
) -> Result<DispatchOutcome, KernelError> {
    let this = f.get(ctx, 0)?;
    let generation = f.get(ctx, 1)?;
    let revision = f.get(ctx, 2)?;
    let op = f.get(ctx, 3)?;
    let object = f.get(ctx, 4)?;
    if op == 3 {
        let out = f.get(ctx, 5)?;
        if !com::access(ctx, out, 4, Prot::WRITE)? {
            return release(ctx, f, INVALID);
        }
        ctx.cpu.write_mem(out, &object.to_le_bytes())?;
        com::scope(ctx, &f)?.references.clear();
        return com::finish(ctx, f, 0);
    }
    if !ctx
        .kernel
        .com
        .bindings
        .objects
        .get(&this)
        .is_some_and(|b| b.generation == generation && b.revision == revision)
    {
        return release(ctx, f, UNEXPECTED);
    }
    let mut refs = Vec::new();
    match op {
        1 => {
            ctx.kernel
                .com
                .bindings
                .objects
                .get_mut(&this)
                .unwrap()
                .bound
                .push(object);
            com::scope(ctx, &f)?.references.clear();
        }
        2 | 5 => {
            let temp = f.get(ctx, 6)?;
            let Some(key) = key(ctx, temp + 20)? else {
                return release(ctx, f, INVALID);
            };
            let b = ctx.kernel.com.bindings.objects.get_mut(&this).unwrap();
            let old = if op == 2 {
                b.params.insert(key, object)
            } else {
                b.params.remove(&key)
            };
            if op == 2 {
                com::scope(ctx, &f)?.references.clear();
            }
            refs.extend(old);
        }
        4 => {
            let b = ctx.kernel.com.bindings.objects.get_mut(&this).unwrap();
            let index = b.bound.iter().position(|p| *p == object).unwrap();
            b.bound.remove(index);
            refs.push(object);
        }
        6 => {
            refs = std::mem::take(
                &mut ctx
                    .kernel
                    .com
                    .bindings
                    .objects
                    .get_mut(&this)
                    .unwrap()
                    .bound,
            );
        }
        7 => {
            let b = ctx.kernel.com.bindings.objects.remove(&this).unwrap();
            refs.extend(b.bound);
            refs.extend(b.params.into_values());
            ctx.kernel.heap.free(this);
        }
        _ => return Err(KernelError::Dispatch("invalid bind transaction".into())),
    }
    if let Some(b) = ctx.kernel.com.bindings.objects.get_mut(&this) {
        b.revision += 1;
    }
    for object in refs {
        com::own(ctx, &f, object)?;
    }
    release(ctx, f, 0)
}
fn resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = com::enter(ctx)?;
    match f.phase(ctx)? {
        1 => commit(ctx, f),
        3 => {
            let code = f.get(ctx, 7)?;
            release(ctx, f, code)
        }
        _ => Err(KernelError::Dispatch("invalid bind callback stage".into())),
    }
}
