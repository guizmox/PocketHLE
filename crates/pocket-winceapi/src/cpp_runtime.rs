//! The C++ runtime types COREDLL exports: `std::exception`, `type_info` and
//! the RTTI operators behind `dynamic_cast` and `typeid`.
//!
//! Compiled guest code owns the objects, so every field keeps its ARM layout:
//! - `exception`: vtable, message pointer, flag "message is owned"
//! - type descriptor (`type_info`): vtable, cached name, decorated name
//! - complete object locator (one word before a vtable): signature, offset of
//!   the vtable in the object, constructor displacement, type, hierarchy
//! - hierarchy: signature, attributes, base count, base descriptor array
//! - base descriptor: type, nested count, then the three displacements that
//!   lead from the complete object to the base
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Cpu, CpuError, Prot};
use pocket_kernel::{DispatchOutcome, KernelError, KernelState};
use pocket_pe::ImportBinding;

const DLL: &str = "coredll.dll";
const WHAT: &str = "?what@exception@std@@UBAPBDXZ";
const DELETE_EXCEPTION: &str = "__PocketHLE_WinCE_DeleteException";
const DELETE_TYPE_INFO: &str = "__PocketHLE_WinCE_DeleteTypeInfo";
const EXCEPTION_DTOR: &str = "??1exception@std@@UAA@XZ";
const EXCEPTION_COPY: &str = "??0exception@std@@QAA@ABV01@@Z";
const THROW: &str = "__CxxThrowException";
/// Key of the guest data below in the export map, which snapshots keep.
const DATA: &str = "__PocketHLE_WinCE_CppRuntimeData";
const MAX_BASES: u32 = 4096;
const MAX_NAME: u32 = 4096;

pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        (
            "??0exception@std@@QAA@XZ",
            exception_default as crate::Handler,
        ),
        ("??0exception@std@@QAA@PBD@Z", exception_message),
        (EXCEPTION_COPY, exception_copy),
        ("??4exception@std@@QAAAAV01@ABV01@@Z", exception_assign),
        (EXCEPTION_DTOR, exception_destroy),
        (WHAT, exception_what),
        (DELETE_EXCEPTION, exception_delete),
        (DELETE_TYPE_INFO, type_info_delete),
        ("__RTDynamicCast", dynamic_cast),
        ("__RTtypeid", type_id),
        ("__RTCastToVoid", cast_to_void),
        ("??1type_info@@UAA@XZ", type_info_destroy),
        ("??0type_info@@AAA@ABV0@@Z", type_info_copy),
        ("??4type_info@@AAAAAV0@ABV0@@Z", type_info_copy),
        ("??8type_info@@QBAHABV0@@Z", type_info_equal),
        ("??9type_info@@QBAHABV0@@Z", type_info_differs),
        ("?before@type_info@@QBAHABV1@@Z", type_info_before),
        ("?name@type_info@@QBAPBDXZ", type_info_name),
        ("?raw_name@type_info@@QBAPBDXZ", type_info_raw_name),
    ] {
        d.register_handler(DLL, name, handler);
    }
}

fn done(value: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(value))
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
    match ctx.cpu.check_guest_access(address, size, Prot::READ) {
        Ok(()) => {}
        Err(error @ CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
        Err(_) => return Ok(None),
    }
    let bytes = ctx.cpu.read_mem(address, size)?;
    let mut result = [0; N];
    for (word, bytes) in result.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *word = u32::from_le_bytes(*bytes);
    }
    Ok(Some(result))
}

fn text(ctx: &mut CallCtx<'_>, address: u32) -> Result<Vec<u8>, KernelError> {
    let mut result = Vec::new();
    if address == 0 {
        return Ok(result);
    }
    for offset in 0..MAX_NAME {
        match ctx.cpu.read_mem(address.wrapping_add(offset), 1)?[0] {
            0 => break,
            byte => result.push(byte),
        }
    }
    Ok(result)
}

/// Returns 0 when the guest heap is full.
fn duplicate(ctx: &mut CallCtx<'_>, value: &[u8]) -> Result<u32, KernelError> {
    let DispatchOutcome::ReturnedR0(pointer) =
        crate::coredll::do_alloc(ctx, value.len() as u32 + 1)?
    else {
        return Ok(0);
    };
    if pointer != 0 {
        ctx.cpu.write_mem(pointer, value)?;
        ctx.cpu.write_mem(pointer + value.len() as u32, &[0])?;
    }
    Ok(pointer)
}

// ---- Guest data owned by the runtime ----

#[derive(Clone, Copy)]
struct Data(u32);
impl Data {
    const SIZE: u32 = 256;
    fn exception_vtable(self) -> u32 {
        self.0
    }
    fn type_info_vtable(self) -> u32 {
        self.0 + 8
    }
    /// `_ThrowInfo` of the exceptions this module raises itself.
    fn bad_cast(self) -> u32 {
        self.0 + 12
    }
    fn bad_typeid(self) -> u32 {
        self.0 + 28
    }
    fn thrown_object(self) -> u32 {
        self.0 + 44
    }
}

fn exports(kernel: &KernelState) -> Option<u32> {
    kernel
        .dynamic_exports
        .iter()
        .find_map(|(module, names)| names.contains_key(WHAT).then_some(*module))
}

fn data(ctx: &mut CallCtx<'_>) -> Result<Data, KernelError> {
    let module = exports(ctx.kernel)
        .ok_or_else(|| KernelError::Loader("COREDLL C++ exports are missing".into()))?;
    let names = &ctx.kernel.dynamic_exports[&module];
    if let Some(&pointer) = names.get(DATA) {
        return Ok(Data(pointer));
    }
    let export = |name: &str| {
        names
            .get(name)
            .copied()
            .ok_or_else(|| KernelError::Loader(format!("COREDLL export {name} is missing")))
    };
    let (delete, what, delete_type, destroy, copy) = (
        export(DELETE_EXCEPTION)?,
        export(WHAT)?,
        export(DELETE_TYPE_INFO)?,
        export(EXCEPTION_DTOR)?,
        export(EXCEPTION_COPY)?,
    );
    let DispatchOutcome::ReturnedR0(p) = crate::coredll::do_alloc(ctx, Data::SIZE)? else {
        unreachable!("allocation returns a value")
    };
    if p == 0 {
        return Err(KernelError::Loader(
            "Cannot allocate the C++ runtime data".into(),
        ));
    }
    let data = Data(p);
    let mut bytes = Vec::new();
    let mut push = |values: &[u32]| {
        for value in values {
            bytes.extend(value.to_le_bytes());
        }
    };
    // Offsets of the records that follow the thrown object.
    let (cast_list, typeid_list) = (p + 56, p + 68);
    let (exception_catch, cast_catch, typeid_catch) = (p + 80, p + 108, p + 136);
    let (exception_type, cast_type, typeid_type) = (p + 164, p + 192, p + 220);
    push(&[delete, what, delete_type]);
    push(&[0, destroy, 0, cast_list]);
    push(&[0, destroy, 0, typeid_list]);
    push(&[0, 0, 0]);
    push(&[2, cast_catch, exception_catch]);
    push(&[2, typeid_catch, exception_catch]);
    for descriptor in [exception_type, cast_type, typeid_type] {
        push(&[0, descriptor, 0, u32::MAX, 0, 12, copy]);
    }
    for name in [
        ".?AVexception@std@@",
        ".?AVbad_cast@std@@",
        ".?AVbad_typeid@std@@",
    ] {
        bytes.extend(data.type_info_vtable().to_le_bytes());
        bytes.extend([0; 4]);
        let mut field = name.as_bytes().to_vec();
        field.resize(20, 0);
        // The longest name fills the field, and the next word is a zero.
        bytes.extend(field);
    }
    bytes.resize(Data::SIZE as usize, 0);
    ctx.cpu.write_mem(p, &bytes)?;
    ctx.kernel
        .dynamic_exports
        .get_mut(&module)
        .unwrap()
        .insert(DATA.into(), p);
    Ok(data)
}

/// Point the two vtable imports at real vtables, not at function stubs.
pub(crate) fn bind_data_imports(
    cpu: &mut dyn Cpu,
    kernel: &mut KernelState,
) -> Result<(), KernelError> {
    let imports: Vec<_> = kernel
        .image_imports
        .iter()
        .filter(|import| import.dll.eq_ignore_ascii_case(DLL))
        .filter_map(|import| {
            let exception = match &import.binding {
                ImportBinding::Ordinal(1579) => true,
                ImportBinding::Ordinal(1580) => false,
                ImportBinding::Name(name) if name == "??_7exception@std@@6B@" => true,
                ImportBinding::Name(name) if name == "??_7type_info@@6B@" => false,
                _ => return None,
            };
            Some((import.iat_va, import.binding.clone(), exception))
        })
        .collect();
    if exports(kernel).is_none() {
        return Ok(());
    }
    for (iat_va, binding, exception) in imports {
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0,
            iat_va,
            dll: DLL.into(),
            binding,
            friendly_name: None,
        };
        let mut ctx = CallCtx {
            cpu: &mut *cpu,
            kernel: &mut *kernel,
            thunk: &thunk,
        };
        let data = data(&mut ctx)?;
        let vtable = if exception {
            data.exception_vtable()
        } else {
            data.type_info_vtable()
        };
        put(&mut ctx, iat_va, vtable)?;
    }
    Ok(())
}

/// Continue in `__CxxThrowException` as if the caller had thrown.
fn raise(
    ctx: &mut CallCtx<'_>,
    message: &[u8],
    cast: bool,
) -> Result<DispatchOutcome, KernelError> {
    let data = data(ctx)?;
    let module = exports(ctx.kernel).unwrap();
    let throw = *ctx.kernel.dynamic_exports[&module]
        .get(THROW)
        .ok_or_else(|| KernelError::Loader(format!("COREDLL export {THROW} is missing")))?;
    let object = data.thrown_object();
    release_message(ctx, object)?;
    construct(ctx, object, message)?;
    let info = if cast {
        data.bad_cast()
    } else {
        data.bad_typeid()
    };
    ctx.cpu.write_reg(ArmReg::R0, object)?;
    ctx.cpu.write_reg(ArmReg::R1, info)?;
    Ok(DispatchOutcome::JumpTo(throw))
}

// ---- std::exception ----

fn construct(ctx: &mut CallCtx<'_>, this: u32, message: &[u8]) -> Result<(), KernelError> {
    let vtable = data(ctx)?.exception_vtable();
    let copy = duplicate(ctx, message)?;
    put(ctx, this, vtable)?;
    put(ctx, this + 4, copy)?;
    put(ctx, this + 8, u32::from(copy != 0))
}

fn release_message(ctx: &mut CallCtx<'_>, this: u32) -> Result<(), KernelError> {
    let [message, owned] = words(ctx, this + 4)?.unwrap_or_default();
    if owned != 0 && message != 0 {
        ctx.kernel.heap.free(message);
    }
    put(ctx, this + 4, 0)?;
    put(ctx, this + 8, 0)
}

/// An unowned message is static text and is shared.
fn copy_message(ctx: &mut CallCtx<'_>, this: u32, source: u32) -> Result<(), KernelError> {
    let [mut message, mut owned] = words(ctx, source.wrapping_add(4))?.unwrap_or_default();
    if owned != 0 {
        let value = text(ctx, message)?;
        message = duplicate(ctx, &value)?;
        owned = u32::from(message != 0);
    }
    put(ctx, this + 4, message)?;
    put(ctx, this + 8, owned)
}

fn exception_default(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let vtable = data(ctx)?.exception_vtable();
    put(ctx, this, vtable)?;
    put(ctx, this + 4, 0)?;
    put(ctx, this + 8, 0)?;
    done(this)
}

fn exception_message(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    if message == 0 {
        return exception_default(ctx);
    }
    let message = text(ctx, message)?;
    construct(ctx, this, &message)?;
    done(this)
}

fn exception_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    let vtable = data(ctx)?.exception_vtable();
    put(ctx, this, vtable)?;
    copy_message(ctx, this, source)?;
    done(this)
}

fn exception_assign(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    if this != source {
        release_message(ctx, this)?;
        copy_message(ctx, this, source)?;
    }
    done(this)
}

fn exception_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let vtable = data(ctx)?.exception_vtable();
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
    let [message] = words(ctx, this.wrapping_add(4))?.unwrap_or_default();
    if message != 0 {
        return done(message);
    }
    // Keep the default text in the object, so its destructor frees it.
    let text = duplicate(ctx, b"Unknown exception")?;
    put(ctx, this + 4, text)?;
    put(ctx, this + 8, u32::from(text != 0))?;
    done(text)
}

// ---- RTTI ----

struct Object {
    complete: u32,
    descriptor: u32,
    hierarchy: u32,
}

/// Find the complete object from a pointer to any of its polymorphic parts.
fn locate(ctx: &mut CallCtx<'_>, object: u32) -> Result<Option<Object>, KernelError> {
    let Some([vtable]) = words(ctx, object)? else {
        return Ok(None);
    };
    let Some([locator]) = words(ctx, vtable.wrapping_sub(4))? else {
        return Ok(None);
    };
    let Some([signature, offset, construction, descriptor, hierarchy]) = words(ctx, locator)?
    else {
        return Ok(None);
    };
    if signature != 0 || words::<2>(ctx, descriptor)?.is_none() {
        return Ok(None);
    }
    let mut complete = object.wrapping_sub(offset);
    if construction != 0 {
        // The part moves while a class with virtual bases is constructed.
        let [moved] = words(ctx, object.wrapping_sub(construction))?.unwrap_or_default();
        complete = complete.wrapping_sub(moved);
    }
    Ok(Some(Object {
        complete,
        descriptor,
        hierarchy,
    }))
}

fn type_name(ctx: &mut CallCtx<'_>, descriptor: u32) -> Result<Vec<u8>, KernelError> {
    text(ctx, descriptor.wrapping_add(8))
}

fn dynamic_cast(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let target = ctx.arg_u32(3)?;
    let reference = ctx.arg_u32(4)? != 0;
    if pointer == 0 {
        return done(0);
    }
    let Some(object) = locate(ctx, pointer)? else {
        return raise(ctx, b"Access violation - no RTTI data!", false);
    };
    // Each image has its own descriptors, so compare names, not addresses.
    let wanted = type_name(ctx, target)?;
    if let Some([_, _, count, bases]) = words(ctx, object.hierarchy)? {
        for index in 0..count.min(MAX_BASES) {
            let Some([base]) = words(ctx, bases.wrapping_add(index * 4))? else {
                break;
            };
            let Some([descriptor, _, member, table, slot]) = words(ctx, base)? else {
                break;
            };
            if descriptor != target && type_name(ctx, descriptor)? != wanted {
                continue;
            }
            let mut result = object.complete;
            if table as i32 >= 0 {
                // A virtual base: its offset is in the virtual base table.
                result = result.wrapping_add(table);
                let [table] = words(ctx, result)?.unwrap_or_default();
                let [offset] = words(ctx, table.wrapping_add(slot))?.unwrap_or_default();
                result = result.wrapping_add(offset);
            }
            return done(result.wrapping_add(member));
        }
    }
    if reference {
        return raise(ctx, b"Bad dynamic_cast!", true);
    }
    done(0)
}

fn type_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    if object == 0 {
        return raise(ctx, b"Attempted a typeid of NULL pointer!", false);
    }
    match locate(ctx, object)? {
        Some(object) => done(object.descriptor),
        None => raise(ctx, b"Bad read pointer - no RTTI data!", false),
    }
}

fn cast_to_void(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return done(0);
    }
    match locate(ctx, pointer)? {
        Some(object) => done(object.complete),
        None => raise(ctx, b"Access violation - no RTTI data!", false),
    }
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
    done(this.wrapping_add(8))
}
fn type_info_name(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let [cached] = words(ctx, this.wrapping_add(4))?.unwrap_or_default();
    if cached != 0 {
        return done(cached);
    }
    let raw = type_name(ctx, this)?;
    let Some(name) = readable_name(&String::from_utf8_lossy(&raw)) else {
        return done(this.wrapping_add(8));
    };
    let pointer = duplicate(ctx, name.as_bytes())?;
    put(ctx, this + 4, pointer)?;
    done(pointer)
}
/// Copying is private in C++. The compiler never calls it on two types.
fn type_info_copy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    done(this)
}
fn type_info_destroy(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let [cached] = words(ctx, this.wrapping_add(4))?.unwrap_or_default();
    if cached != 0 {
        ctx.kernel.heap.free(cached);
        put(ctx, this + 4, 0)?;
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
