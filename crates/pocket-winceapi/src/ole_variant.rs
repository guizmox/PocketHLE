//! Shared Automation variant lifetime; DOM and native components use one ABI.
use crate::{guest_memory::access, native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{automation::ArrayVector, DispatchOutcome, KernelError};
const INVALID: u32 = 0x80070057;
const OUT_OF_MEMORY: u32 = 0x8007000e;
const NOT_IMPLEMENTED: u32 = 0x80004001;
const BAD_INDEX: u32 = 0x8002000b;
const POINTER: u32 = 0x80004003;
fn ret(code: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(code))
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for dll in ["oleaut32.dll", "coredll.dll"] {
        d.register_handler(dll, "VariantInit", init);
        d.register_handler(dll, "VariantClear", clear);
        d.register_handler(dll, "VariantCopy", copy_variant);
        d.register_handler(dll, "VariantCopyInd", copy_variant_indirect);
        d.register_handler(dll, "DispGetParam", disp_get_param);
        d.register_handler(dll, "SafeArrayCreateVector", create_vector);
        d.register_handler(dll, "SafeArrayCreate", create_array);
        d.register_handler(dll, "SafeArrayGetDim", get_dimensions);
        d.register_handler(dll, "SafeArrayGetElement", get_element);
        d.register_handler(dll, "SafeArrayPutElement", put_element);
        d.register_handler(dll, "SafeArrayDestroy", destroy_array);
    }
}

fn disp_get_param(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const PARAM_NOT_FOUND: u32 = 0x8002_0004;
    const TYPE_MISMATCH: u32 = 0x8002_0005;
    const BAD_VARTYPE: u32 = 0x8002_0008;

    let params = ctx.arg_u32(0)?;
    let position = ctx.arg_u32(1)?;
    let target = ctx.arg_u32(2)? as u16;
    let output = ctx.arg_u32(3)?;
    let arg_error = ctx.arg_u32(4)?;
    if !access(ctx, params, 16, Prot::READ)?
        || !access(ctx, output, 16, Prot::READ | Prot::WRITE)?
        || (arg_error != 0 && !access(ctx, arg_error, 4, Prot::WRITE)?)
    {
        return ret(INVALID);
    }
    let Some(size) = crate::ole_automation::variant_argument_size(target) else {
        return ret(BAD_VARTYPE);
    };
    if matches!(target, 9 | 13) {
        // Interface coercion must perform QueryInterface/AddRef in the guest.
        return ret(BAD_VARTYPE);
    }
    let args = ctx.cpu.read_u32_le(params)?;
    let named = ctx.cpu.read_u32_le(params + 4)?;
    let count = ctx.cpu.read_u32_le(params + 8)?;
    let named_count = ctx.cpu.read_u32_le(params + 12)?;
    if named_count > count
        || count > u16::MAX as u32
        || (named_count != 0 && !access(ctx, named, named_count * 4, Prot::READ)?)
    {
        return ret(INVALID);
    }
    let mut index = None;
    for i in 0..named_count {
        if ctx.cpu.read_u32_le(named + i * 4)? == position {
            index = Some(i);
            break;
        }
    }
    let Some(index) =
        index.or_else(|| (position < count - named_count).then(|| count - 1 - position))
    else {
        return ret(PARAM_NOT_FOUND);
    };
    let Some(source) = args.checked_add(index * 16).filter(|_| args != 0) else {
        return ret(INVALID);
    };
    if !access(ctx, source, 16, Prot::READ)? {
        return ret(INVALID);
    }
    let Some(words) = crate::ole_automation::coerce_argument(ctx, source, target)? else {
        if arg_error != 0 {
            ctx.cpu.write_mem(arg_error, &index.to_le_bytes())?;
        }
        return ret(TYPE_MISMATCH);
    };
    let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
    let mut result = vec![0; 16];
    if target == 12 {
        result.copy_from_slice(&bytes);
    } else {
        result[..2].copy_from_slice(&target.to_le_bytes());
        result[8..8 + size as usize].copy_from_slice(&bytes[..size as usize]);
    }
    replace_variant(ctx, output, result)
}
fn create_vector(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let vartype = ctx.arg_u32(0)? as u16;
    let bound = (ctx.arg_u32(2)?, ctx.arg_u32(1)? as i32);
    create_array_with_bounds(ctx, vartype, &[bound], 0x2010)
}

fn create_array(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let vartype = ctx.arg_u32(0)? as u16;
    let dimensions = ctx.arg_u32(1)?;
    let address = ctx.arg_u32(2)?;
    if dimensions == 0
        || dimensions > u32::from(u16::MAX)
        || !access(
            ctx,
            address,
            dimensions * ArrayVector::BOUND_BYTES,
            Prot::READ,
        )?
    {
        return ret(0);
    }
    let bytes = ctx
        .cpu
        .read_mem(address, dimensions * ArrayVector::BOUND_BYTES)?;
    let bounds: Vec<_> = bytes
        .chunks_exact(8)
        .rev()
        .map(|b| {
            (
                u32::from_le_bytes(b[..4].try_into().unwrap()),
                i32::from_le_bytes(b[4..].try_into().unwrap()),
            )
        })
        .collect();
    create_array_with_bounds(ctx, vartype, &bounds, 0)
}

fn create_array_with_bounds(
    ctx: &mut CallCtx<'_>,
    vartype: u16,
    bounds: &[(u32, i32)],
    mut features: u16,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.com.automation.arrays.len() >= pocket_kernel::automation::MAX_OBJECTS
        || bounds
            .iter()
            .any(|&(n, lower)| i64::from(lower) + i64::from(n) - 1 > i64::from(i32::MAX))
    {
        return ret(0);
    }
    let elements = if bounds.iter().any(|&(count, _)| count == 0) {
        0
    } else {
        let Some(count) = bounds
            .iter()
            .try_fold(1u32, |total, &(count, _)| total.checked_mul(count))
        else {
            return ret(0);
        };
        count
    };
    let array = ArrayVector {
        vartype,
        elements,
        dimensions: bounds.len() as u16,
    };
    let (Some(size), Some(element_size)) = (array.allocation_size(), array.element_size()) else {
        return ret(0);
    };
    features |= match vartype {
        8 => 0x0100,  // FADF_BSTR
        12 => 0x0800, // FADF_VARIANT
        _ => 0,
    };
    let DispatchOutcome::ReturnedR0(pointer) = crate::coredll::do_alloc(ctx, size)? else {
        return ret(0);
    };
    if pointer == 0 {
        return ret(0);
    }

    let mut descriptor = Vec::with_capacity(array.data_offset() as usize);
    descriptor.extend_from_slice(&array.dimensions.to_le_bytes());
    descriptor.extend_from_slice(&features.to_le_bytes());
    descriptor.extend_from_slice(&element_size.to_le_bytes());
    descriptor.extend_from_slice(&0u32.to_le_bytes()); // cLocks
    descriptor.extend_from_slice(&(pointer + array.data_offset()).to_le_bytes());
    for &(count, lower) in bounds {
        descriptor.extend_from_slice(&count.to_le_bytes());
        descriptor.extend_from_slice(&lower.to_le_bytes());
    }
    if let Err(error) = ctx.cpu.write_mem(pointer, &descriptor) {
        ctx.kernel.heap.free(pointer);
        return Err(error.into());
    }
    ctx.kernel.com.automation.arrays.insert(pointer, array);
    ret(pointer)
}

fn copyable_variant_bstr(raw: &[u8]) -> Result<u32, u32> {
    let vartype = u16::from_le_bytes(raw[..2].try_into().unwrap());
    // Scalar and BYREF values need no additional ownership. Deep copy of
    // nested arrays and interface references requires Automation callbacks.
    match vartype {
        8 => Ok(u32::from_le_bytes(raw[8..12].try_into().unwrap())),
        0..=7 | 10 | 11 | 14 | 16..=23 | 0x4002..=0x400e | 0x4010..=0x4017 | 0x6002..=0x6017 => {
            Ok(0)
        }
        _ => Err(NOT_IMPLEMENTED),
    }
}

fn get_dimensions(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if !access(ctx, pointer, 2, Prot::READ)? {
        return ret(0);
    }
    ret(u32::from(ctx.cpu.read_u16_le(pointer)?))
}

fn element_address(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    indices: u32,
    array: ArrayVector,
) -> Result<Result<u32, u32>, KernelError> {
    if !access(ctx, indices, u32::from(array.dimensions) * 4, Prot::READ)?
        || !access(ctx, pointer, array.data_offset(), Prot::READ)?
    {
        return Ok(Err(INVALID));
    }
    // CE stores bounds in reverse order and walks the indices from last to first.
    let mut offset = 0u32;
    for bound in 0..u32::from(array.dimensions) {
        let address = pointer + ArrayVector::HEADER_BYTES + bound * ArrayVector::BOUND_BYTES;
        let count = ctx.cpu.read_u32_le(address)?;
        let lower = ctx.cpu.read_u32_le(address + 4)? as i32;
        let index_slot = u32::from(array.dimensions) - 1 - bound;
        let index = ctx.cpu.read_u32_le(indices + index_slot * 4)? as i32;
        let relative = i64::from(index) - i64::from(lower);
        if !(0..i64::from(count)).contains(&relative) {
            return Ok(Err(BAD_INDEX));
        }
        let next = u64::from(offset) * u64::from(count) + relative as u64;
        if next >= u64::from(array.elements) {
            return Ok(Err(INVALID));
        }
        offset = next as u32;
    }
    Ok(Ok(pointer
        + array.data_offset()
        + offset * array.element_size().unwrap()))
}

fn element_string(vartype: u16, raw: &[u8]) -> Result<(usize, u32), u32> {
    match vartype {
        8 => Ok((0, u32::from_le_bytes(raw[..4].try_into().unwrap()))),
        12 => copyable_variant_bstr(raw).map(|string| (8, string)),
        _ => Ok((0, 0)),
    }
}

fn write_element(
    ctx: &mut CallCtx<'_>,
    destination: u32,
    vartype: u16,
    mut value: Vec<u8>,
) -> Result<u32, KernelError> {
    let (offset, source) = match element_string(vartype, &value) {
        Ok(pair) => pair,
        Err(error) => return Ok(error),
    };
    let mut copy = 0;
    if source != 0 {
        let Some(length) = crate::msxml::bstr_byte_length(ctx, source)? else {
            return Ok(INVALID);
        };
        copy = crate::msxml::alloc_bstr_bytes(ctx, source, length)?;
        if copy == 0 {
            return Ok(OUT_OF_MEMORY);
        }
        value[offset..offset + 4].copy_from_slice(&copy.to_le_bytes());
    }
    if let Err(error) = ctx.cpu.write_mem(destination, &value) {
        if copy != 0 {
            crate::msxml::free_bstr(ctx, copy)?;
        }
        return Err(error.into());
    }
    Ok(0)
}

fn get_element(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (pointer, indices, output) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let Some(array) = ctx.kernel.com.automation.arrays.get(&pointer).copied() else {
        return ret(INVALID);
    };
    let source = match element_address(ctx, pointer, indices, array)? {
        Ok(source) => source,
        Err(error) => return ret(error),
    };
    let size = array.element_size().unwrap();
    if !access(ctx, source, size, Prot::READ)? || !access(ctx, output, size, Prot::WRITE)? {
        return ret(INVALID);
    }
    let raw = ctx.cpu.read_mem(source, size)?;
    ret(write_element(ctx, output, array.vartype, raw)?)
}

fn put_element(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (pointer, indices, source) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    let Some(array) = ctx.kernel.com.automation.arrays.get(&pointer).copied() else {
        return ret(INVALID);
    };
    let destination = match element_address(ctx, pointer, indices, array)? {
        Ok(destination) => destination,
        Err(error) => return ret(error),
    };
    let size = array.element_size().unwrap();
    if !access(ctx, destination, size, Prot::READ | Prot::WRITE)? {
        return ret(INVALID);
    }
    let value = if array.vartype == 8 {
        source.to_le_bytes().to_vec()
    } else {
        if !access(ctx, source, size, Prot::READ)? {
            return ret(INVALID);
        }
        ctx.cpu.read_mem(source, size)?
    };
    let old = ctx.cpu.read_mem(destination, size)?;
    let (_, old_string) = match element_string(array.vartype, &old) {
        Ok(pair) => pair,
        Err(error) => return ret(error),
    };
    let code = write_element(ctx, destination, array.vartype, value)?;
    if code == 0 && old_string != 0 {
        crate::msxml::free_bstr(ctx, old_string)?;
    }
    ret(code)
}

fn release_array(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    vartype: Option<u16>,
) -> Result<u32, KernelError> {
    if pointer == 0 {
        return Ok(0);
    }
    let Some(array) = ctx.kernel.com.automation.arrays.get(&pointer).copied() else {
        return Ok(0x80004001); // Unowned descriptors are not ours to destroy.
    };
    if vartype.is_some_and(|vartype| vartype != array.vartype) {
        return Ok(0x80020008); // DISP_E_BADVARTYPE
    }
    if !access(ctx, pointer, array.data_offset(), Prot::READ)? {
        return Ok(POINTER);
    }
    if ctx.cpu.read_u32_le(pointer + 8)? != 0 {
        return Ok(0x8002000d); // DISP_E_ARRAYISLOCKED
    }
    if matches!(array.vartype, 8 | 12) {
        let size = array.element_size().unwrap();
        let data = pointer + array.data_offset();
        if array.elements != 0 && !access(ctx, data, array.elements * size, Prot::READ)? {
            return Ok(POINTER);
        }
        let mut strings = Vec::new();
        for element in 0..array.elements {
            let slot = data + element * size;
            let value = if array.vartype == 8 {
                ctx.cpu.read_u32_le(slot)?
            } else {
                let raw = ctx.cpu.read_mem(slot, size)?;
                match copyable_variant_bstr(&raw) {
                    Ok(string) => string,
                    Err(error) => return Ok(error),
                }
            };
            if value != 0 {
                strings.push(value);
            }
        }
        for string in strings {
            crate::msxml::free_bstr(ctx, string)?;
        }
    }
    ctx.kernel.com.automation.arrays.remove(&pointer);
    ctx.kernel.heap.free(pointer);
    Ok(0)
}

fn destroy_array(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    ret(release_array(ctx, pointer, None)?)
}

fn copy_variant(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_variant_value(ctx, false)
}

fn copy_variant_indirect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    copy_variant_value(ctx, true)
}

fn copy_variant_value(
    ctx: &mut CallCtx<'_>,
    indirect: bool,
) -> Result<DispatchOutcome, KernelError> {
    let destination = ctx.arg_u32(0)?;
    let source = ctx.arg_u32(1)?;
    if !access(ctx, source, 16, Prot::READ)?
        || !access(ctx, destination, 16, Prot::READ | Prot::WRITE)?
    {
        return ret(INVALID);
    }
    if source == destination && !indirect {
        return ret(0);
    }
    let mut value = ctx.cpu.read_mem(source, 16)?;
    if indirect {
        // VT_VARIANT|VT_BYREF may wrap a second VARIANT, including a scalar
        // reference. Bound traversal so a malformed chain cannot loop.
        for _ in 0..32 {
            if u16::from_le_bytes(value[..2].try_into().unwrap()) != 0x400c {
                break;
            }
            let reference = u32::from_le_bytes(value[8..12].try_into().unwrap());
            if !access(ctx, reference, 16, Prot::READ)? {
                return ret(INVALID);
            }
            value = ctx.cpu.read_mem(reference, 16)?;
        }
        let vartype = u16::from_le_bytes(value[..2].try_into().unwrap());
        if vartype & 0x4000 != 0 {
            let base = vartype & !0x4000;
            let size = match base {
                16 | 17 => 1,
                2 | 11 | 18 => 2,
                3 | 4 | 8 | 10 | 19 | 22 | 23 => 4,
                5 | 6 | 7 | 20 | 21 => 8,
                _ => return ret(NOT_IMPLEMENTED),
            };
            let reference = u32::from_le_bytes(value[8..12].try_into().unwrap());
            if !access(ctx, reference, size, Prot::READ)? {
                return ret(INVALID);
            }
            let data = ctx.cpu.read_mem(reference, size)?;
            value.fill(0);
            value[..2].copy_from_slice(&base.to_le_bytes());
            value[8..8 + size as usize].copy_from_slice(&data);
        }
    }
    replace_variant(ctx, destination, value)
}

fn replace_variant(
    ctx: &mut CallCtx<'_>,
    destination: u32,
    value: Vec<u8>,
) -> Result<DispatchOutcome, KernelError> {
    let old = ctx.cpu.read_mem(destination, 16)?;
    let old_string = match copyable_variant_bstr(&old) {
        Ok(string) => string,
        Err(error) => return ret(error),
    };
    let code = write_element(ctx, destination, 12, value)?;
    if code == 0 && old_string != 0 {
        crate::msxml::free_bstr(ctx, old_string)?;
    }
    ret(code)
}

fn init(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if access(ctx, pointer, 16, Prot::WRITE)? {
        ctx.cpu.write_mem(pointer, &[0; 16])?;
    }
    ret(0)
}
fn clear(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        let frame = com::enter(ctx)?;
        return com::finish(ctx, frame, 0);
    }
    let pointer = ctx.arg_u32(0)?;
    if !access(ctx, pointer, 16, Prot::READ | Prot::WRITE)? {
        return ret(POINTER);
    }
    let vt = ctx.cpu.read_u16_le(pointer)?;
    let base = vt & 0x0fff;
    let byref = vt & 0x4000 != 0;
    let array = vt & 0x2000 != 0;
    let scalar = matches!(base, 0..=14 | 16..=23);
    if vt & 0x9000 != 0
        || !scalar
        || (base == 12 && !byref && !array)
        || (byref && matches!(base, 0 | 1))
    {
        return ret(0x80020008); // DISP_E_BADVARTYPE
    }
    if array && !byref {
        let descriptor = ctx.cpu.read_u32_le(pointer + 8)?;
        let result = release_array(ctx, descriptor, Some(base))?;
        if result != 0 {
            return ret(result);
        }
    }
    if !array && !byref && base == 8 {
        let string = ctx.cpu.read_u32_le(pointer + 8)?;
        crate::msxml::free_bstr(ctx, string)?;
    } else if !array && !byref && matches!(base, 9 | 13) {
        let object = ctx.cpu.read_u32_le(pointer + 8)?;
        if object != 0 {
            if com::method(ctx, object, 2)?.is_none() {
                return ret(POINTER);
            }
            let Some((frame, _)) = com::begin(ctx, 20)? else {
                return ret(0x8007000e);
            };
            com::own(ctx, &frame, object)?;
            // Transfer the owned reference before entering reentrant guest
            // Release. The shared continuation/exception path retires it once.
            ctx.cpu.write_mem(pointer, &[0; 16])?;
            return com::release_one(ctx, &frame, 0, 1);
        }
    }
    // BYREF pointees remain the caller's property, including BSTR/interfaces.
    ctx.cpu.write_mem(pointer, &[0; 16])?;
    ret(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bluetooth::tests::call,
        mfc::tests::{drive_with, framework_setup},
    };
    use pocket_cpu::{regs::ArmReg, Cpu};
    use pocket_kernel::Dispatcher;
    use pocket_snapshot::fields::FieldSet;

    #[test]
    fn disp_get_param_selects_named_and_positional_arguments_and_owns_bstrs() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let before = kernel.heap.free_bytes();
        let mut invoke = |cpu: &mut _, kernel: &mut _, name, args: &[u32]| {
            call(cpu, kernel, &mut dispatcher, "oleaut32.dll", name, args)
        };
        let text: Vec<_> = "desktop"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1400, &text).unwrap();
        let DispatchOutcome::ReturnedR0(string) =
            invoke(&mut cpu, &mut kernel, "SysAllocString", &[0x1400])
        else {
            panic!("expected BSTR pointer");
        };
        assert_ne!(string, 0);

        let params: Vec<_> = [0x1500u32, 0x1600, 2, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        cpu.write_mem(0x1480, &params).unwrap();
        cpu.write_mem(0x1500, &3u16.to_le_bytes()).unwrap();
        cpu.write_mem(0x1508, &42u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1510, &8u16.to_le_bytes()).unwrap();
        cpu.write_mem(0x1518, &string.to_le_bytes()).unwrap();
        cpu.write_mem(0x1600, &(-3i32).to_le_bytes()).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                "DispGetParam",
                &[0x1480, 0, 8, 0x1700, 0x1800]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let copy = cpu.read_u32_le(0x1708).unwrap();
        assert_ne!(copy, string);
        assert_eq!(cpu.read_mem(copy, text.len() as u32).unwrap(), text);
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                "DispGetParam",
                &[0x1480, 0, 3, 0x1700, 0x1800]
            ),
            DispatchOutcome::ReturnedR0(0x8002_0005)
        );
        assert_eq!(cpu.read_u32_le(0x1800).unwrap(), 1);
        assert_eq!(cpu.read_u32_le(0x1708).unwrap(), copy);
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                "DispGetParam",
                &[0x1480, (-3i32) as u32, 2, 0x1700, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u16_le(0x1708).unwrap(), 42);
        invoke(&mut cpu, &mut kernel, "SysFreeString", &[string]);
        assert_eq!(kernel.heap.free_bytes(), before);
    }

    #[test]
    fn variant_array_copies_elements_and_releases_owned_strings() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let before = kernel.heap.free_bytes();
        let mut invoke = |cpu: &mut _, kernel: &mut _, name, args: &[u32]| {
            call(cpu, kernel, &mut dispatcher, "oleaut32.dll", name, args)
        };
        let bounds: Vec<_> = [2i32, -1, 3, 10]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect();
        cpu.write_mem(0x1400, &bounds).unwrap();
        let DispatchOutcome::ReturnedR0(array) =
            invoke(&mut cpu, &mut kernel, "SafeArrayCreate", &[12, 2, 0x1400])
        else {
            panic!("expected array pointer");
        };
        assert_ne!(array, 0);
        assert_eq!(
            invoke(&mut cpu, &mut kernel, "SafeArrayGetDim", &[array]),
            DispatchOutcome::ReturnedR0(2)
        );
        let bstr: Vec<_> = "guest"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1480, &bstr).unwrap();
        let DispatchOutcome::ReturnedR0(string) =
            invoke(&mut cpu, &mut kernel, "SysAllocString", &[0x1480])
        else {
            panic!("expected BSTR pointer");
        };
        assert_ne!(string, 0);
        cpu.write_mem(0x1430, &[0; 16]).unwrap();
        cpu.write_mem(0x1430, &8u16.to_le_bytes()).unwrap();
        cpu.write_mem(0x1438, &string.to_le_bytes()).unwrap();
        cpu.write_mem(0x1410, &0i32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1414, &11i32.to_le_bytes()).unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                "SafeArrayPutElement",
                &[array, 0x1410, 0x1430]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            invoke(&mut cpu, &mut kernel, "VariantClear", &[0x1430]),
            DispatchOutcome::ReturnedR0(0)
        );
        let saved = kernel.capture_snapshot().unwrap();
        let mut archive = Vec::new();
        pocket_snapshot::fields::Plan::new(&saved)
            .unwrap()
            .write(&mut archive)
            .unwrap();
        pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
            .unwrap()
            .restore(&mut kernel)
            .unwrap();
        assert_eq!(
            invoke(
                &mut cpu,
                &mut kernel,
                "SafeArrayGetElement",
                &[array, 0x1410, 0x1450]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let copied = cpu.read_u32_le(0x1458).unwrap();
        assert_eq!(cpu.read_mem(copied, bstr.len() as u32).unwrap(), bstr);
        let data = cpu.read_u32_le(array + 12).unwrap();
        let stored = cpu.read_u32_le(data + 3 * 16 + 8).unwrap();
        assert_ne!(copied, stored);
        assert_eq!(cpu.read_mem(stored, bstr.len() as u32).unwrap(), bstr);
        assert_eq!(
            invoke(&mut cpu, &mut kernel, "SafeArrayDestroy", &[array]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            invoke(&mut cpu, &mut kernel, "VariantClear", &[0x1450]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.heap.free_bytes(), before);
    }

    #[test]
    fn byte_vector_is_owned_until_variant_clear_and_respects_locks() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let before = kernel.heap.free_bytes();
        let DispatchOutcome::ReturnedR0(array) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "oleaut32.dll",
            "SafeArrayCreateVector",
            &[17, 0, 7],
        ) else {
            panic!("expected array pointer")
        };
        assert_ne!(array, 0);
        let data = cpu.read_u32_le(array + 12).unwrap();
        assert_eq!(cpu.read_mem(data, 7).unwrap(), [0; 7]);
        let mut variant = [0; 16];
        variant[..2].copy_from_slice(&0x2011u16.to_le_bytes());
        variant[8..12].copy_from_slice(&array.to_le_bytes());
        cpu.write_mem(0x1400, &variant).unwrap();
        cpu.write_mem(array + 8, &1u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "oleaut32.dll",
                "VariantClear",
                &[0x1400]
            ),
            DispatchOutcome::ReturnedR0(0x8002000d)
        );
        assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), variant);
        cpu.write_mem(array + 8, &0u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "oleaut32.dll",
                "VariantClear",
                &[0x1400]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), [0; 16]);
        assert_eq!(kernel.heap.free_bytes(), before);
    }

    #[test]
    fn scalar_and_borrowed_variants_clear_without_touching_the_pointee() {
        let (mut cpu, mut kernel, mut d) = framework_setup();
        for vt in [
            0u16, 1, 2, 3, 4, 5, 6, 7, 10, 11, 14, 16, 17, 18, 19, 20, 21, 22, 23, 0x4008, 0x4009,
            0x400c, 0x400d, 0x6003,
        ] {
            let mut raw = [0xa5; 16];
            raw[..2].copy_from_slice(&vt.to_le_bytes());
            cpu.write_mem(0x1400, &raw).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut d,
                    "oleaut32.dll",
                    "VariantClear",
                    &[0x1400]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), [0; 16]);
        }
        for (vt, error) in [
            (0x2003u16, 0x80004001u32),
            (0xffff, 0x80020008),
            (12, 0x80020008),
        ] {
            let mut raw = [0xa5; 16];
            raw[..2].copy_from_slice(&vt.to_le_bytes());
            cpu.write_mem(0x1400, &raw).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut d,
                    "coredll.dll",
                    "VariantClear",
                    &[0x1400]
                ),
                DispatchOutcome::ReturnedR0(error)
            );
            assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), raw);
        }
    }
    #[test]
    fn interface_variant_releases_once_across_a_checkpoint_and_reentrant_clear() {
        for vt in [9u16, 13] {
            let (mut cpu, mut kernel, mut d) = framework_setup();
            cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
            cpu.write_mem(0x1100, &0x1200u32.to_le_bytes()).unwrap();
            cpu.write_mem(0x1208, &0x6020u32.to_le_bytes()).unwrap();
            cpu.write_mem(0x1400, &[0; 16]).unwrap();
            cpu.write_mem(0x1400, &vt.to_le_bytes()).unwrap();
            cpu.write_mem(0x1408, &0x1100u32.to_le_bytes()).unwrap();
            cpu.write_reg(ArmReg::R0, 0x1400).unwrap();
            let before = kernel.heap.free_bytes();
            let mut releases = 0;
            let thunk = pocket_kernel::Thunk {
                thunk_va: 0x70001000,
                iat_va: 0,
                dll: "oleaut32.dll".into(),
                binding: pocket_pe::ImportBinding::Name("VariantClear".into()),
                friendly_name: None,
            };
            let result = drive_with(
                &mut cpu,
                &mut kernel,
                &mut d,
                thunk,
                128,
                |pc, cpu, k, d| {
                    assert_eq!(pc, 0x6020);
                    assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), 0x1100);
                    releases += 1;
                    assert_eq!(cpu.read_mem(0x1400, 16).unwrap(), [0; 16]);
                    // The normal native COM frame, not a variant-specific host stack,
                    // owns the suspended call and its protected temporary storage.
                    let saved = k.capture_snapshot().unwrap();
                    let mut bytes = Vec::new();
                    pocket_snapshot::fields::Plan::new(&saved)
                        .unwrap()
                        .write(&mut bytes)
                        .unwrap();
                    pocket_kernel::KernelSnapshot::read_archive(&mut bytes.as_slice())
                        .unwrap()
                        .restore(k)
                        .unwrap();
                    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                    cpu.write_reg(ArmReg::Sp, sp - 0x100).unwrap();
                    cpu.write_reg(ArmReg::R0, 0x1400).unwrap();
                    let nested = pocket_kernel::Thunk {
                        thunk_va: 0x70002000,
                        iat_va: 0,
                        dll: "oleaut32.dll".into(),
                        binding: pocket_pe::ImportBinding::Name("VariantClear".into()),
                        friendly_name: None,
                    };
                    assert_eq!(
                        d.dispatch(cpu, &nested, k).unwrap(),
                        DispatchOutcome::ReturnedR0(0)
                    );
                    cpu.write_reg(ArmReg::Sp, sp).unwrap();
                    0
                },
            );
            assert_eq!(result, 0);
            assert_eq!(releases, 1);
            assert!(kernel.com.native.scopes.is_empty());
            assert_eq!(kernel.heap.free_bytes(), before);
        }
    }
}
