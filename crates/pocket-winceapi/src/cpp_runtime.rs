//! The C++ runtime types COREDLL exports: `std::exception`, `type_info` and
//! the RTTI operators behind `dynamic_cast` and `typeid`.
//!
//! Compiled guest code owns the objects, so every field keeps its ARM layout:
//! - `exception`: vtable, message pointer, flag "message is owned"
//! - type descriptor (`type_info`): vtable, cached name, decorated name
//! - complete object locator (pointer at vtable[-1]): signature, offset of
//!   the vtable in the object, constructor displacement, type, hierarchy
//! - hierarchy: signature, attributes, base count, base descriptor array
//! - base descriptor: type, nested count, then the three displacements that
//!   lead from the complete object to the base
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Cpu, Prot};
use pocket_kernel::{DispatchOutcome, KernelError, KernelState};
use pocket_pe::ImportBinding;
mod metadata;
mod rtti;
pub(crate) use metadata::finish_catch_copy;
use metadata::{data, Class, Thrown};
use rtti::{cast_to_void, dynamic_cast, type_id};

const DLL: &str = "coredll.dll";
const WHAT: &str = "?what@exception@std@@UBAPBDXZ";
const DELETE_EXCEPTION: &str = "__PocketHLE_WinCE_DeleteException";
const DELETE_TYPE_INFO: &str = "__PocketHLE_WinCE_DeleteTypeInfo";
const EXCEPTION_DTOR: &str = "??1exception@std@@UAA@XZ";
const EXCEPTION_COPY: &str = "??0exception@std@@QAA@ABV01@@Z";
const DESTROY_THROWN: &str = "__PocketHLE_WinCE_DestroyThrown";
const THROW: &str = "__CxxThrowException";
const MAX_BASES: u32 = 4096;
const MAX_NAME: u32 = 4096;

const HANDLERS: &[(&str, crate::Handler)] = &[
    ("??0exception@std@@QAA@XZ", exception_default),
    ("??0exception@std@@QAA@PBD@Z", exception_message),
    (EXCEPTION_COPY, exception_copy),
    ("??4exception@std@@QAAAAV01@ABV01@@Z", exception_assign),
    (EXCEPTION_DTOR, exception_destroy),
    (WHAT, exception_what),
    (DELETE_EXCEPTION, exception_delete),
    (DESTROY_THROWN, destroy_thrown),
    (DELETE_TYPE_INFO, type_info_delete),
    ("__RTDynamicCast", dynamic_cast),
    ("__RTtypeid", type_id),
    ("__RTCastToVoid", cast_to_void),
    ("??1type_info@@UAA@XZ", type_info_destroy),
    ("??8type_info@@QBAHABV0@@Z", type_info_equal),
    ("??9type_info@@QBAHABV0@@Z", type_info_differs),
    ("?before@type_info@@QBAHABV1@@Z", type_info_before),
    ("?name@type_info@@QBAPBDXZ", type_info_name),
    ("?raw_name@type_info@@QBAPBDXZ", type_info_raw_name),
];

/// A dispatch failure is distinct from a legitimate null pointer cast.
pub(crate) fn owns_handler(handler: crate::Handler) -> bool {
    HANDLERS
        .iter()
        .any(|&(_, registered)| std::ptr::fn_addr_eq(handler, registered))
}

pub(crate) fn register(d: &mut WinCeDispatcher) {
    for &(name, handler) in HANDLERS {
        d.register_handler(DLL, name, handler);
    }
}

fn done(value: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(value))
}

fn write_words(ctx: &mut CallCtx<'_>, address: u32, values: &[u32]) -> Result<(), KernelError> {
    let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    Ok(ctx.cpu.write_mem(address, &bytes)?)
}

fn put(ctx: &mut CallCtx<'_>, address: u32, value: u32) -> Result<(), KernelError> {
    Ok(ctx.cpu.write_mem(address, &value.to_le_bytes())?)
}

fn words<const N: usize>(
    ctx: &mut CallCtx<'_>,
    address: u32,
) -> Result<Option<[u32; N]>, KernelError> {
    let size = N as u32 * 4;
    if address == 0 || address.checked_add(size).is_none() {
        return Ok(None);
    }
    if !crate::guest_memory::access(ctx, address, size, Prot::READ)? {
        return Ok(None);
    }
    let bytes = ctx.cpu.read_mem(address, size)?;
    let mut result = [0; N];
    for (word, bytes) in result.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    Ok(Some(result))
}

fn invalid() -> KernelError {
    KernelError::Dispatch("invalid CE C++ object or metadata".into())
}

fn require<const N: usize>(ctx: &mut CallCtx<'_>, address: u32) -> Result<[u32; N], KernelError> {
    words(ctx, address)?.ok_or_else(invalid)
}

fn text(ctx: &mut CallCtx<'_>, address: u32) -> Result<Vec<u8>, KernelError> {
    if address == 0 {
        return Err(invalid());
    }
    let mut result = Vec::new();
    for offset in 0..MAX_NAME {
        let p = address.checked_add(offset).ok_or_else(invalid)?;
        match ctx.cpu.read_mem(p, 1)?[0] {
            0 => return Ok(result),
            byte => result.push(byte),
        }
    }
    Err(KernelError::Dispatch("unterminated CE C++ string".into()))
}

fn allocate(ctx: &mut CallCtx<'_>, size: u32) -> Result<u32, KernelError> {
    match crate::coredll::do_alloc(ctx, size)? {
        DispatchOutcome::ReturnedR0(p) if p != 0 => Ok(p),
        _ => Err(KernelError::Loader("CE C++ allocation failed".into())),
    }
}

fn duplicate(ctx: &mut CallCtx<'_>, value: &[u8]) -> Result<u32, KernelError> {
    let mut bytes = value.to_vec();
    bytes.push(0);
    let p = allocate(ctx, bytes.len() as u32)?;
    if let Err(error) = ctx.cpu.write_mem(p, &bytes) {
        ctx.kernel.heap.free(p);
        return Err(error.into());
    }
    Ok(p)
}

/// Static COREDLL imports are HLE-owned. An image ordinal table replaces
/// the entire bundled table, including holes and renumbered data exports.
pub(crate) fn bind_data_imports(
    dispatcher: &WinCeDispatcher,
    cpu: &mut dyn Cpu,
    kernel: &mut KernelState,
) -> Result<(), KernelError> {
    let mut slots = Vec::new();
    for import in &kernel.image_imports {
        if !import.dll.eq_ignore_ascii_case(DLL) {
            continue;
        }
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0,
            iat_va: import.iat_va,
            dll: DLL.into(),
            binding: import.binding.clone(),
            friendly_name: match &import.binding {
                ImportBinding::Ordinal(o) => crate::resolve_ordinal_for_arch(DLL, *o, cpu.arch()),
                _ => None,
            },
        };
        let exception = match dispatcher.profile_import_name(&thunk).as_str() {
            "??_7exception@std@@6B@" => true,
            "??_7type_info@@6B@" => false,
            _ => continue,
        };
        slots.push((thunk, exception));
    }
    for (thunk, exception) in slots {
        let mut ctx = CallCtx {
            cpu,
            kernel,
            thunk: &thunk,
        };
        let data = data(&mut ctx)?;
        let address = if exception {
            data.vtable(Class::Exception)
        } else {
            data.vtable(Class::TypeInfo)
        };
        put(&mut ctx, thunk.iat_va, address)?;
    }
    Ok(())
}

/// Continue in `__CxxThrowException` as if the caller had thrown.
fn raise(
    ctx: &mut CallCtx<'_>,
    message: &[u8],
    thrown: Thrown,
) -> Result<DispatchOutcome, KernelError> {
    let data = data(ctx)?;
    let throw = crate::guest_callbacks::service(ctx, THROW)?;
    let object = allocate(ctx, 12)?;
    if let Err(error) = construct(ctx, object, message, data.vtable(thrown.class())) {
        ctx.kernel.heap.free(object);
        return Err(error);
    }
    let info = data.throw_info(thrown);
    if let Err(error) = ctx
        .cpu
        .write_reg(ArmReg::R0, object)
        .and_then(|_| ctx.cpu.write_reg(ArmReg::R1, info))
    {
        release_message(ctx, object)?;
        ctx.kernel.heap.free(object);
        return Err(error.into());
    }
    Ok(DispatchOutcome::JumpTo(throw))
}

/// Only synthetic ThrowInfo records own their object. Ordinary guest
/// destructors must never free stack storage.
fn destroy_thrown(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    release_message(ctx, object)?;
    ctx.kernel.heap.free(object);
    done(0)
}

// ---- std::exception ----

fn writable(ctx: &mut CallCtx<'_>, this: u32, size: u32) -> Result<(), KernelError> {
    if !crate::guest_memory::access(ctx, this, size, Prot::WRITE)? {
        return Err(invalid());
    }
    Ok(())
}

fn construct(
    ctx: &mut CallCtx<'_>,
    this: u32,
    message: &[u8],
    vtable: u32,
) -> Result<(), KernelError> {
    writable(ctx, this, 12)?;
    let copy = duplicate(ctx, message)?;
    if let Err(error) = write_words(ctx, this, &[vtable, copy, 1]) {
        ctx.kernel.heap.free(copy);
        return Err(error);
    }
    Ok(())
}

fn release_message(ctx: &mut CallCtx<'_>, this: u32) -> Result<(), KernelError> {
    let [_, message, owned] = require(ctx, this)?;
    write_words(ctx, this + 4, &[0, 0])?;
    if owned != 0 && message != 0 {
        ctx.kernel.heap.free(message);
    }
    Ok(())
}

/// Prepare the entire replacement before releasing the old message.
fn copy_message(
    ctx: &mut CallCtx<'_>,
    this: u32,
    source: u32,
    assign: bool,
) -> Result<(), KernelError> {
    writable(ctx, this, 12)?;
    let [vtable, old, release] = if assign {
        require(ctx, this)?
    } else {
        [data(ctx)?.vtable(Class::Exception), 0, 0]
    };
    let [_, mut message, owned] = require(ctx, source)?;
    if owned != 0 {
        let value = text(ctx, message)?;
        message = duplicate(ctx, &value)?;
    }
    if let Err(error) = write_words(ctx, this, &[vtable, message, owned]) {
        if owned != 0 {
            ctx.kernel.heap.free(message);
        }
        return Err(error);
    }
    if release != 0 && old != 0 {
        ctx.kernel.heap.free(old);
    }
    Ok(())
}

fn exception_default(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    writable(ctx, this, 12)?;
    let vtable = data(ctx)?.vtable(Class::Exception);
    write_words(ctx, this, &[vtable, 0, 0])?;
    done(this)
}

fn exception_message(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    if message == 0 {
        return exception_default(ctx);
    }
    let message = text(ctx, message)?;
    let vtable = data(ctx)?.vtable(Class::Exception);
    construct(ctx, this, &message, vtable)?;
    done(this)
}

fn exception_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    copy_message(ctx, this, source, false)?;
    done(this)
}

fn exception_assign(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    if this != source {
        copy_message(ctx, this, source, true)?;
    }
    done(this)
}

fn exception_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    writable(ctx, this, 12)?;
    let vtable = data(ctx)?.vtable(Class::Exception);
    put(ctx, this, vtable)?;
    release_message(ctx, this)?;
    done(this)
}

/// The vtable entry: bit 0 of the second argument asks to free the object.
fn exception_delete(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    release_message(ctx, this)?;
    if ctx.arg_u32(1)? & 1 != 0 {
        ctx.kernel.heap.free(this);
    }
    done(this)
}

fn exception_what(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let [_, message, _] = require(ctx, this)?;
    if message != 0 {
        return done(message);
    }
    // Keep the default text in the object, so its destructor frees it.
    writable(ctx, this, 12)?;
    let text = duplicate(ctx, b"Unknown exception")?;
    if let Err(error) = write_words(ctx, this + 4, &[text, 1]) {
        ctx.kernel.heap.free(text);
        return Err(error);
    }
    done(text)
}

fn type_name(ctx: &mut CallCtx<'_>, descriptor: u32) -> Result<Vec<u8>, KernelError> {
    require::<2>(ctx, descriptor)?;
    let name = text(ctx, descriptor + 8)?;
    if name.is_empty() {
        return Err(invalid());
    }
    Ok(name)
}

// ---- type_info ----

fn compare(ctx: &mut CallCtx<'_>) -> Result<std::cmp::Ordering, KernelError> {
    let (left, right) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    if left == right {
        return Ok(std::cmp::Ordering::Equal);
    }
    let left = type_name(ctx, left)?;
    Ok(left.cmp(&type_name(ctx, right)?))
}
fn type_info_equal(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = compare(ctx)?.is_eq();
    done(result.into())
}
fn type_info_differs(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = compare(ctx)?.is_ne();
    done(result.into())
}
fn type_info_before(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let result = compare(ctx)?.is_lt();
    done(result.into())
}
fn type_info_raw_name(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    type_name(ctx, this)?;
    done(this + 8)
}
fn type_info_name(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let [_, cached] = require(ctx, this)?;
    if cached != 0 {
        return done(cached);
    }
    let raw = type_name(ctx, this)?;
    let Some(name) = readable_name(&String::from_utf8_lossy(&raw)) else {
        return done(this + 8);
    };
    writable(ctx, this + 4, 4)?;
    let pointer = duplicate(ctx, name.as_bytes())?;
    if let Err(error) = put(ctx, this + 4, pointer) {
        ctx.kernel.heap.free(pointer);
        return Err(error);
    }
    done(pointer)
}
fn type_info_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let [_, cached] = require(ctx, this)?;
    if cached != 0 {
        put(ctx, this + 4, 0)?;
        ctx.kernel.heap.free(cached);
    }
    done(this)
}
fn type_info_delete(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    type_info_destroy(ctx)?;
    if ctx.arg_u32(1)? & 1 != 0 {
        ctx.kernel.heap.free(this);
    }
    done(this)
}

/// `.?AVInner@Outer@@` is `class Outer::Inner`. Templates and compound types
/// need a full demangler; they keep their decorated name.
fn readable_name(raw: &str) -> Option<String> {
    let basic = match raw {
        ".D" => "char",
        ".C" => "signed char",
        ".E" => "unsigned char",
        ".F" => "short",
        ".G" => "unsigned short",
        ".H" => "int",
        ".I" => "unsigned int",
        ".J" => "long",
        ".K" => "unsigned long",
        ".M" => "float",
        ".N" => "double",
        ".O" => "long double",
        ".X" => "void",
        ".PAX" => "void *",
        "._N" => "bool",
        "._J" => "__int64",
        "._K" => "unsigned __int64",
        "._W" => "wchar_t",
        _ => "",
    };
    if !basic.is_empty() {
        return Some(basic.into());
    }
    let (kind, rest) = [
        (".?AV", "class"),
        (".?AU", "struct"),
        (".?AT", "union"),
        (".?AW4", "enum"),
    ]
    .iter()
    .find_map(|(prefix, kind)| Some((kind, raw.strip_prefix(prefix)?)))?;
    let path = rest.strip_suffix("@@")?;
    let mut scopes: Vec<_> = path.split('@').collect();
    if scopes.iter().any(|scope| {
        scope.is_empty()
            || scope.contains(['?', '$'])
            || scope.starts_with(|c: char| c.is_ascii_digit())
    }) {
        return None;
    }
    scopes.reverse();
    Some(format!("{kind} {}", scopes.join("::")))
}

#[cfg(test)]
#[path = "cpp_runtime_tests.rs"]
mod tests;
