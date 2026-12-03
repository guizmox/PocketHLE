//! Real ICreateErrorInfo/IErrorInfo objects. Thread slots own one COM reference;
//! native AddRef/Release use the same protected, checkpointed COM continuations.
use crate::{native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{com_error::Error, DispatchOutcome, KernelError};
const POINTER: u32 = 0x80004003;
const INVALID: u32 = 0x80070057;
const MEMORY: u32 = 0x8007000e;
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const CREATE: [u8; 16] = [
    0x40, 0x33, 0xf0, 0x22, 0x7d, 0x54, 0x1b, 0x10, 0x8e, 0x65, 8, 0, 0x2b, 0x2b, 0xd1, 0x19,
];
const INFO: [u8; 16] = [
    0x20, 0xb1, 0xf2, 0x1c, 0x7d, 0x54, 0x1b, 0x10, 0x8e, 0x65, 8, 0, 0x2b, 0x2b, 0xd1, 0x19,
];
const COMMON: [&str; 3] = ["error_query", "error_add_ref", "error_release"];
const SET: [&str; 5] = [
    "error_set_guid",
    "error_set_source",
    "error_set_description",
    "error_set_help_file",
    "error_set_help_context",
];
const GET: [&str; 5] = [
    "error_get_guid",
    "error_get_source",
    "error_get_description",
    "error_get_help_file",
    "error_get_help_context",
];
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for dll in ["oleaut32.dll", "coredll.dll"] {
        d.register_handler(dll, "CreateErrorInfo", create);
        d.register_handler(dll, "SetErrorInfo", set);
        d.register_handler(dll, "GetErrorInfo", get);
    }
    for n in COMMON.into_iter().chain(SET).chain(GET) {
        d.register_handler("ole32.dll", n, method);
    }
}
fn create(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(0)?;
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER);
    }
    ctx.cpu.write_mem(out, &[0; 4])?;
    if ctx.kernel.com.errors.objects.len() >= 4096 {
        return ret(MEMORY);
    }
    let methods: Vec<_> = COMMON.into_iter().chain(SET).collect();
    let Some(creator) = com::object(ctx, &methods)? else {
        return ret(MEMORY);
    };
    let methods: Vec<_> = COMMON.into_iter().chain(GET).collect();
    let reader = match com::object(ctx, &methods) {
        Ok(Some(reader)) => reader,
        Ok(None) => {
            ctx.kernel.heap.free(creator);
            return ret(MEMORY);
        }
        Err(error) => {
            ctx.kernel.heap.free(creator);
            return Err(error);
        }
    };
    ctx.kernel.com.errors.objects.insert(
        creator,
        Error {
            reader,
            refs: 1,
            guid: [0; 16],
            source: String::new(),
            description: String::new(),
            help_file: String::new(),
            help_context: 0,
        },
    );
    if let Err(error) = ctx.cpu.write_mem(out, &creator.to_le_bytes()) {
        let _ = ctx.kernel.com.errors.release(&mut ctx.kernel.heap, creator);
        return Err(error.into());
    }
    ret(0)
}
fn method(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let Some(id) = ctx.kernel.com.errors.id(this) else {
        return ret(POINTER);
    };
    let name = crate::import_name(ctx.thunk);
    if name == "error_release" {
        return ret(ctx
            .kernel
            .com
            .errors
            .release(&mut ctx.kernel.heap, this)
            .unwrap_or(0));
    }
    if name == "error_add_ref" {
        let e = ctx.kernel.com.errors.objects.get_mut(&id).unwrap();
        let Some(n) = e.refs.checked_add(1) else {
            return ret(MEMORY);
        };
        e.refs = n;
        return ret(n);
    }
    let p = ctx.arg_u32(1)?;
    if name == "error_query" {
        let out = ctx.arg_u32(2)?;
        if !com::access(ctx, out, 4, Prot::WRITE)? || !com::access(ctx, p, 16, Prot::READ)? {
            return ret(POINTER);
        }
        ctx.cpu.write_mem(out, &[0; 4])?;
        let bytes = ctx.cpu.read_mem(p, 16)?;
        let e = ctx.kernel.com.errors.objects.get_mut(&id).unwrap();
        let target = if bytes == CREATE || bytes == UNKNOWN {
            id
        } else if bytes == INFO {
            e.reader
        } else {
            return ret(0x80004002);
        };
        let Some(n) = e.refs.checked_add(1) else {
            return ret(MEMORY);
        };
        ctx.cpu.write_mem(out, &target.to_le_bytes())?;
        e.refs = n;
        return ret(0);
    }
    let setting = name.starts_with("error_set_");
    let field = name
        .trim_start_matches("error_set_")
        .trim_start_matches("error_get_");
    if setting {
        if field == "guid" {
            if !com::access(ctx, p, 16, Prot::READ)? {
                return ret(POINTER);
            }
            let guid = ctx.cpu.read_mem(p, 16)?.try_into().unwrap();
            ctx.kernel.com.errors.objects.get_mut(&id).unwrap().guid = guid;
        } else if field == "help_context" {
            ctx.kernel
                .com
                .errors
                .objects
                .get_mut(&id)
                .unwrap()
                .help_context = p;
        } else {
            let Some(text) = crate::guest_memory::text(ctx, p, 32768)? else {
                return ret(POINTER);
            };
            let total: usize = ctx
                .kernel
                .com
                .errors
                .objects
                .values()
                .map(|e| e.source.len() + e.description.len() + e.help_file.len())
                .sum();
            let e = &ctx.kernel.com.errors.objects[&id];
            let old = match field {
                "source" => e.source.len(),
                "description" => e.description.len(),
                "help_file" => e.help_file.len(),
                _ => return ret(INVALID),
            };
            if total.saturating_sub(old).saturating_add(text.len()) > 16 * 1024 * 1024 {
                return ret(MEMORY);
            }
            let e = ctx.kernel.com.errors.objects.get_mut(&id).unwrap();
            match field {
                "source" => e.source = text,
                "description" => e.description = text,
                "help_file" => e.help_file = text,
                _ => return ret(INVALID),
            }
        }
        return ret(0);
    }
    let length = if field == "guid" { 16 } else { 4 };
    if !com::access(ctx, p, length, Prot::WRITE)? {
        return ret(POINTER);
    }
    let e = ctx.kernel.com.errors.objects[&id].clone();
    if field == "guid" {
        ctx.cpu.write_mem(p, &e.guid)?;
    } else if field == "help_context" {
        ctx.cpu.write_mem(p, &e.help_context.to_le_bytes())?;
    } else {
        ctx.cpu.write_mem(p, &[0; 4])?;
        let text = match field {
            "source" => e.source,
            "description" => e.description,
            "help_file" => e.help_file,
            _ => return ret(INVALID),
        };
        let string = crate::msxml::alloc_bstr(ctx, &text)?;
        if string == 0 {
            return ret(MEMORY);
        }
        if let Err(error) = ctx.cpu.write_mem(p, &string.to_le_bytes()) {
            crate::msxml::free_bstr(ctx, string)?;
            return Err(error.into());
        }
    }
    ret(0)
}
fn get(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != 0 {
        return ret(INVALID);
    }
    let out = ctx.arg_u32(1)?;
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER);
    }
    let slot = ctx
        .kernel
        .com
        .errors
        .slots
        .get(&ctx.kernel.current_thread)
        .copied()
        .unwrap_or(0);
    ctx.cpu.write_mem(out, &slot.to_le_bytes())?;
    ctx.kernel
        .com
        .errors
        .slots
        .remove(&ctx.kernel.current_thread);
    ret(u32::from(slot == 0))
}
fn assign(ctx: &mut CallCtx<'_>, new: u32) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        let f = com::enter(ctx)?;
        if f.phase(ctx)? == 2 {
            let code = f.get(ctx, 1)?;
            return com::finish(ctx, f, code);
        }
        let new = f.get(ctx, 0)?;
        com::own(ctx, &f, new)?;
        if ctx.kernel.com.errors.slots.len() >= 4096
            && !ctx
                .kernel
                .com
                .errors
                .slots
                .contains_key(&ctx.kernel.current_thread)
        {
            f.set(ctx, 1, MEMORY)?;
            return com::release_one(ctx, &f, 0, 2);
        }
        let old = ctx
            .kernel
            .com
            .errors
            .slots
            .insert(ctx.kernel.current_thread, new);
        com::scope(ctx, &f)?.references.pop(); // ownership transfers to the thread slot
        if let Some(old) = old {
            com::own(ctx, &f, old)?;
            return com::release_one(ctx, &f, 0, 2);
        }
        return com::finish(ctx, f, 0);
    }
    if new != 0
        && ctx.kernel.com.errors.slots.len() >= 4096
        && !ctx
            .kernel
            .com
            .errors
            .slots
            .contains_key(&ctx.kernel.current_thread)
    {
        return ret(MEMORY);
    }
    if new == 0 {
        let Some(old) = ctx
            .kernel
            .com
            .errors
            .slots
            .get(&ctx.kernel.current_thread)
            .copied()
        else {
            return ret(0);
        };
        if com::method(ctx, old, 2)?.is_none() {
            return ret(POINTER);
        }
        let Some((f, _)) = com::begin(ctx, 20)? else {
            return ret(MEMORY);
        };
        com::own(ctx, &f, old)?;
        ctx.kernel
            .com
            .errors
            .slots
            .remove(&ctx.kernel.current_thread);
        return com::release_one(ctx, &f, 0, 2);
    }
    let Some(add) = com::method(ctx, new, 1)? else {
        return ret(POINTER);
    };
    if com::method(ctx, new, 2)?.is_none() {
        return ret(POINTER);
    }
    let Some((f, _)) = com::begin(ctx, 20)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, new)?;
    f.call_args(ctx, 1, add, &[new])
}
fn set(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        return assign(ctx, 0);
    }
    if ctx.arg_u32(0)? != 0 {
        return ret(INVALID);
    }
    let new = ctx.arg_u32(1)?;
    assign(ctx, new)
}
pub(crate) fn clear_current(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    if !com::active(ctx)?
        && !ctx
            .kernel
            .com
            .errors
            .slots
            .contains_key(&ctx.kernel.current_thread)
    {
        return Ok(None);
    }
    match assign(ctx, 0)? {
        DispatchOutcome::ReturnedR0(0) => Ok(None),
        other => Ok(Some(other)),
    }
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
    fn error_object_thread_transfer_and_snapshot_balance_ownership() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x70080000, 65536, Prot::ALL).unwrap();
        let exports = d
            .dynamic_names("ole32.dll")
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, 0x70080000 + i as u32 * 32))
            .collect();
        k.dynamic_exports
            .insert(pocket_kernel::OLE32_MODULE_HANDLE, exports);
        let initial = k.heap.free_bytes();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "CreateErrorInfo",
                &[0x1100]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let creator = cpu.read_u32_le(0x1100).unwrap();
        let text: Vec<_> = "native error"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1400, &text).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_set_description",
                &[creator, 0x1400]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        cpu.write_mem(0x1500, &INFO).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_query",
                &[creator, 0x1500, 0x1300]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let reader = cpu.read_u32_le(0x1300).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_release",
                &[creator]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "oleaut32.dll".into(),
            binding: pocket_pe::ImportBinding::Name("SetErrorInfo".into()),
            friendly_name: None,
        };
        let mut checkpoint = false;
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, reader).unwrap();
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut k,
                &mut d,
                thunk.clone(),
                128,
                |pc, cpu, k, d| {
                    let name = k.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]
                        .iter()
                        .find_map(|(n, &p)| (p == pc).then_some(n.clone()))
                        .unwrap();
                    if !checkpoint {
                        let saved = k.capture_snapshot().unwrap();
                        let mut b = Vec::new();
                        pocket_snapshot::fields::Plan::new(&saved)
                            .unwrap()
                            .write(&mut b)
                            .unwrap();
                        pocket_kernel::KernelSnapshot::read_archive(&mut b.as_slice())
                            .unwrap()
                            .restore(k)
                            .unwrap();
                        checkpoint = true;
                    }
                    let t = pocket_kernel::Thunk {
                        thunk_va: pc,
                        iat_va: 0,
                        dll: "ole32.dll".into(),
                        binding: pocket_pe::ImportBinding::Name(name),
                        friendly_name: None,
                    };
                    let DispatchOutcome::ReturnedR0(v) = d.dispatch(cpu, &t, k).unwrap() else {
                        panic!("unexpected error-info callback");
                    };
                    v
                }
            ),
            0
        );
        assert!(checkpoint);
        assert_eq!(k.com.errors.slots.get(&0), Some(&reader));
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_release",
                &[reader]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        // Bad outputs never consume the thread's owned reference.
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "GetErrorInfo",
                &[0, 0]
            ),
            DispatchOutcome::ReturnedR0(POINTER)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "GetErrorInfo",
                &[0, 0x1300]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), reader);
        assert!(k.com.errors.slots.is_empty());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_get_description",
                &[reader, 0x1100]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let string = cpu.read_u32_le(0x1100).unwrap();
        assert_eq!(cpu.read_mem(string, text.len() as u32).unwrap(), text);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "SysFreeString",
                &[string]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "error_release",
                &[reader]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(k.heap.free_bytes(), initial);
        assert!(k.com.errors.objects.is_empty());
        assert!(k.com.native.scopes.is_empty());
    }
    #[test]
    fn final_apartment_uninitialize_releases_thread_error_through_saved_callback() {
        let (mut cpu, mut k, mut d) = framework_setup();
        cpu.map_region(0x70080000, 65536, Prot::ALL).unwrap();
        let exports = d
            .dynamic_names("ole32.dll")
            .into_iter()
            .enumerate()
            .map(|(i, n)| (n, 0x70080000 + i as u32 * 32))
            .collect();
        k.dynamic_exports
            .insert(pocket_kernel::OLE32_MODULE_HANDLE, exports);
        let initial = k.heap.free_bytes();
        for status in [0, 1] {
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "ole32.dll", "CoInitialize", &[0]),
                DispatchOutcome::ReturnedR0(status)
            );
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "CreateErrorInfo",
                &[0x1100]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let creator = cpu.read_u32_le(0x1100).unwrap();
        // Transfer the only reference to the thread, as SetErrorInfo + caller Release do.
        k.com.errors.slots.insert(0, creator);
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "ole32.dll", "CoUninitialize", &[]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(k.com.errors.owns(creator));
        let thunk = pocket_kernel::Thunk {
            thunk_va: 0x70001000,
            iat_va: 0,
            dll: "ole32.dll".into(),
            binding: pocket_pe::ImportBinding::Name("CoUninitialize".into()),
            friendly_name: None,
        };
        let mut checkpoint = false;
        assert_eq!(
            drive_with(&mut cpu, &mut k, &mut d, thunk, 128, |pc, cpu, k, d| {
                let saved = k.capture_snapshot().unwrap();
                let mut b = Vec::new();
                pocket_snapshot::fields::Plan::new(&saved)
                    .unwrap()
                    .write(&mut b)
                    .unwrap();
                pocket_kernel::KernelSnapshot::read_archive(&mut b.as_slice())
                    .unwrap()
                    .restore(k)
                    .unwrap();
                checkpoint = true;
                let name = k.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]
                    .iter()
                    .find_map(|(n, &p)| (p == pc).then_some(n.clone()))
                    .unwrap();
                let t = pocket_kernel::Thunk {
                    thunk_va: pc,
                    iat_va: 0,
                    dll: "ole32.dll".into(),
                    binding: pocket_pe::ImportBinding::Name(name),
                    friendly_name: None,
                };
                let DispatchOutcome::ReturnedR0(v) = d.dispatch(cpu, &t, k).unwrap() else {
                    panic!("error release");
                };
                v
            }),
            0
        );
        assert!(checkpoint);
        assert!(k.com.errors.objects.is_empty());
        assert!(k.com.errors.slots.is_empty());
        assert!(k.com.native.apartments.is_empty());
        assert!(k.com.native.scopes.is_empty());
        assert_eq!(k.heap.free_bytes(), initial);
    }
}
