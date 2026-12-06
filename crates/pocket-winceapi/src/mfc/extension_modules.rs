//! CE3 extension modules publish resource scope through the MFC module chain.
use super::callbacks::Frame;
use super::*;
use pocket_cpu::Prot;
use std::collections::HashSet;

pub(super) const LINK_BYTES: u32 = 64;
const LINK_NEXT: u32 = 0x3c;
const EXTENSIONS: u32 = 0x2048;
const EXTENSION_BYTES: u32 = 20;
const MAX_LINKS: usize = 4096;

pub(super) const EXPORTS: &[super::Export] = &[
    (
        88,
        "??0CDynLinkLibrary@@QAA@AAUAFX_EXTENSION_MODULE@@H@Z",
        construct,
    ),
    (
        655,
        "?AfxInitExtensionModule@@YAHAAUAFX_EXTENSION_MODULE@@PAUHINSTANCE__@@@Z",
        initialize,
    ),
    (
        699,
        "?AfxTermExtensionModule@@YAXAAUAFX_EXTENSION_MODULE@@H@Z",
        terminate,
    ),
];

fn initialize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (extension, instance) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
    ctx.cpu
        .check_guest_access(extension, EXTENSION_BYTES, Prot::READ | Prot::WRITE)?;
    if word(ctx, extension)? == 0 {
        let module = super::application::state(ctx)?;
        let classes = word(ctx, module + 0x20)?;
        let old_classes = word(ctx, module + 0x1c)?;
        let factories = word(ctx, module + 0x2c)?;
        let old_factories = word(ctx, module + 0x28)?;
        for (offset, value) in [
            (0, 1),
            (4, instance),
            (8, instance),
            (12, classes),
            (16, factories),
        ] {
            put(ctx, extension + offset, value)?;
        }
        put(ctx, module + 0x20, old_classes)?;
        put(ctx, module + 0x2c, old_factories)?;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn construct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (object, extension, system) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    ctx.cpu
        .check_guest_access(extension, EXTENSION_BYTES, Prot::READ)?;
    let module = super::application::state(ctx)?;
    let head = word(ctx, module + EXTENSIONS)?;
    let (instance, resource, classes, factories) = (
        word(ctx, extension + 4)?,
        word(ctx, extension + 8)?,
        word(ctx, extension + 12)?,
        word(ctx, extension + 16)?,
    );
    super::windows::initialize_target(ctx, object, "CDynLinkLibrary", LINK_BYTES)?;
    for (offset, value) in [
        (0x20, instance),
        (0x24, resource),
        (0x28, classes),
        (0x2c, 20),
        (0x30, factories),
        (0x34, 32),
        (0x38, system),
        (LINK_NEXT, head),
    ] {
        put(ctx, object + offset, value)?;
    }
    put(ctx, module + EXTENSIONS, object)?;
    Ok(DispatchOutcome::ReturnedR0(object))
}

// Return the link addresses before any mutation or guest callback. A malformed
// extension chain must not leave the resource list half unlinked.
fn chain(ctx: &mut CallCtx<'_>, root: u32) -> Result<Vec<(u32, u32)>, KernelError> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    let mut link = root;
    let mut object = word(ctx, link)?;
    while object != 0 {
        if links.len() == MAX_LINKS || !seen.insert(object) {
            return Err(KernelError::Dispatch(
                "Invalid MFC extension-module chain".into(),
            ));
        }
        ctx.cpu.check_guest_access(object, LINK_BYTES, Prot::READ)?;
        links.push((link, object));
        link = object + LINK_NEXT;
        object = word(ctx, link)?;
    }
    Ok(links)
}

pub(super) fn deleting(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    let (object, flags) = (frame.arg(ctx, 0)?, frame.arg(ctx, 1)?);
    if frame.fresh {
        if flags & 2 != 0 {
            return Err(KernelError::Dispatch(
                "MFC extension-module vector deletion is not implemented".into(),
            ));
        }
        let root = word(ctx, object + 0x1c)? + EXTENSIONS;
        if let Some((link, _)) = chain(ctx, root)?
            .into_iter()
            .find(|&(_, node)| node == object)
        {
            let next = word(ctx, object + LINK_NEXT)?;
            put(ctx, link, next)?;
        }
        put(ctx, object + LINK_NEXT, 0)?;
        return frame.call_service(ctx, 1, super::command_targets::DESTRUCT, &[object]);
    }
    if flags & 1 != 0 {
        ctx.kernel.heap.free(object);
    }
    frame.finish(ctx, object)
}

fn terminate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let frame = Frame::enter(ctx)?;
    let (extension, all) = (frame.arg(ctx, 0)?, frame.arg(ctx, 1)?);
    if word(ctx, extension)? == 0 {
        return frame.finish(ctx, 0);
    }
    let instance = word(ctx, extension + 4)?;
    let module = super::application::state(ctx)?;
    let links = chain(ctx, module + EXTENSIONS)?;
    let previous = frame.get(ctx, 1)?;
    if links.iter().any(|&(_, node)| node == previous) {
        return Err(KernelError::Dispatch(
            "MFC extension destructor left its resource link registered".into(),
        ));
    }
    for (_, node) in links {
        if all != 0 || word(ctx, node + 0x20)? == instance {
            let count = frame.get(ctx, 0)?;
            if count >= MAX_LINKS as u32 {
                return Err(KernelError::Dispatch(
                    "MFC extension teardown exceeds its bound".into(),
                ));
            }
            frame.set(ctx, 0, count + 1)?;
            frame.set(ctx, 1, node)?;
            return frame.call_virtual(ctx, 1, node, 1, &[1]);
        }
    }
    put(ctx, extension, 0)?;
    frame.finish(ctx, 0)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{framework_setup, result};
    use super::super::window_dispatch::tests::{drive, entry};
    use super::*;
    use crate::bluetooth::tests::call;
    use pocket_cpu::Cpu;

    #[test]
    fn extension_teardown_unlinks_only_its_own_module_and_releases_the_object() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let mut invoke = |name, args: &[u32]| {
            result(call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "mfcce300.dll",
                name,
                args,
            ))
        };
        let module = invoke("?AfxGetModuleState@@YAPAVAFX_MODULE_STATE@@XZ", &[]);
        let first = 0x2200;
        let second = 0x2240;
        assert_eq!(invoke("ord:655", &[first, 0x1000]), 1);
        assert_eq!(invoke("ord:655", &[second, 0x2000]), 1);
        let first_object = invoke("??2@YAPAXI@Z", &[LINK_BYTES]);
        let second_object = invoke("??2@YAPAXI@Z", &[LINK_BYTES]);
        assert_eq!(invoke("ord:88", &[first_object, first, 0]), first_object);
        assert_eq!(invoke("ord:88", &[second_object, second, 0]), second_object);
        let allocated = kernel.heap.free_bytes();
        assert_eq!(cpu.read_u32_le(module + EXTENSIONS).unwrap(), second_object);
        assert_eq!(
            cpu.read_u32_le(second_object + LINK_NEXT).unwrap(),
            first_object
        );
        for extension in [first, second] {
            cpu.write_arg(0, extension).unwrap();
            cpu.write_arg(1, 0).unwrap();
            assert_eq!(
                drive(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    entry(699),
                    |pc, _| panic!("unexpected callback {pc:x}")
                ),
                0
            );
            assert_eq!(cpu.read_u32_le(extension).unwrap(), 0);
            assert_eq!(
                cpu.read_u32_le(module + EXTENSIONS).unwrap(),
                if extension == first { second_object } else { 0 }
            );
            if extension == first {
                assert_eq!(cpu.read_u32_le(second_object + LINK_NEXT).unwrap(), 0);
                assert!(kernel.heap.free_bytes() > allocated);
            }
        }
    }
}
