//! CE3 dialog object lifetime. HWNDs and templates remain owned by WinCE.
use super::*;
pub(super) const EXPORTS: &[(u16, &str, crate::Handler)] = &[
    (77, "??0CDialog@@QAA@IPAVCWnd@@@Z", construct_id),
    (78, "??0CDialog@@QAA@PBGPAVCWnd@@@Z", construct_named),
    (79, "??0CDialog@@QAA@XZ", construct_empty),
    (231, "??1CDialog@@UAA@XZ", destruct),
    (843, "?CheckAutoCenter@CDialog@@UAAHXZ", check_auto_center),
    (
        1458,
        "?GetRuntimeClass@CDialog@@UBAPAUCRuntimeClass@@XZ",
        runtime,
    ),
];
fn check_auto_center(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use pocket_pe::ResourceKey;
    let object = ctx.arg_u32(0)?;
    let template = word(ctx, object + 0x60)?;
    let indirect = word(ctx, object + 0x68)?;
    let handle = word(ctx, object + 0x64)?;
    let bytes = if template != 0 {
        let name = crate::coredll::read_wide_resource_key(ctx, template)?;
        let ty = ResourceKey::Id(5);
        let module = super::resources::module_for(ctx, &name, &ty)?;
        if let Some((resource, base)) =
            crate::coredll::lookup_resource_in_module(ctx.kernel, module, &ty, &name)
        {
            let address = base.checked_add(resource.data_rva).ok_or_else(|| {
                KernelError::Dispatch("MFC dialog template address overflow".into())
            })?;
            ctx.cpu.read_mem(address, resource.size.min(26))?
        } else {
            Vec::new()
        }
    } else if handle != 0 || indirect != 0 {
        let pointer = if handle != 0 { handle } else { indirect };
        let signature = ctx.cpu.read_u32_le(pointer)?;
        let length = if signature >> 16 == 0xffff { 26 } else { 18 };
        ctx.cpu.read_mem(pointer, length)?
    } else {
        Vec::new()
    };
    if bytes.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let field16 = |at| {
        bytes
            .get(at..at + 2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
    };
    let field32 = |at| {
        bytes
            .get(at..at + 4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
    };
    let (style, x, y) = if field16(2) == Some(u16::MAX) {
        (field32(12), field16(18), field16(20))
    } else {
        (field32(0), field16(10), field16(12))
    };
    let eligible = style.is_some_and(|style| style & 0x1801 == 0) && x == Some(0) && y == Some(0);
    Ok(DispatchOutcome::ReturnedR0(u32::from(eligible)))
}
fn construct_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    construct(ctx, 1)
}
fn construct_named(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    construct(ctx, 2)
}
fn construct_empty(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    construct(ctx, 0)
}
fn construct(ctx: &mut CallCtx<'_>, form: u8) -> Result<DispatchOutcome, KernelError> {
    let object = ctx.arg_u32(0)?;
    let template = if form == 0 { 0 } else { ctx.arg_u32(1)? };
    let parent = if form == 0 { 0 } else { ctx.arg_u32(2)? };
    // All constructors first construct CWnd, then zero the 52-byte dialog tail.
    // A named template is borrowed (and can also be MAKEINTRESOURCE); copying
    // or interpreting it here would change native ownership and error timing.
    super::windows::initialize_target(ctx, object, "CDialog", 124)?;
    for (offset, value) in [
        (0x48, 1),
        (0x50, 12),
        (
            0x60,
            if form == 1 {
                template & 0xffff
            } else {
                template
            },
        ),
        (
            0x5c,
            if form == 1 || template >> 16 == 0 {
                template
            } else {
                0
            },
        ),
        (0x70, parent),
    ] {
        put(ctx, object + offset, value)?;
    }
    Ok(DispatchOutcome::ReturnedR0(object))
}
fn runtime(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(super::classes::runtime(
        ctx, "CDialog",
    )?))
}
fn destruct(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    super::common_control_lifetime::destruct(ctx, "CDialog", false)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{framework_setup, result};
    use super::super::window_dispatch::tests::{drive, entry};
    use crate::bluetooth::tests::call;
    use pocket_cpu::Cpu;
    #[test]
    fn constructors_preserve_ce_dialog_layout_and_borrow_template_and_parent() {
        let (mut cpu, mut k, mut d) = framework_setup();
        for (ordinal, template, help) in [
            (77, 0x12345678u32, 0x12345678),
            (78, 0x1234, 0x1234),
            (78, 0x2800, 0x2800),
            (78, 0x12342800, 0),
            (79, 0, 0),
        ] {
            cpu.write_mem(0x1ffc, &[0xa5; 132]).unwrap();
            let got = call(
                &mut cpu,
                &mut k,
                &mut d,
                "mfcce300.dll",
                &format!("ord:{ordinal}"),
                &[0x2000, template, 0x3000],
            );
            assert_eq!(result(got), 0x2000);
            assert_eq!(cpu.read_mem(0x1ffc, 4).unwrap(), [0xa5; 4]);
            assert_eq!(cpu.read_mem(0x207c, 4).unwrap(), [0xa5; 4]);
            assert_eq!(cpu.read_u32_le(0x2048).unwrap(), 1);
            assert_eq!(cpu.read_u32_le(0x2050).unwrap(), 12);
            assert_eq!(cpu.read_u32_le(0x205c).unwrap(), help);
            assert_eq!(
                cpu.read_u32_le(0x2060).unwrap(),
                if ordinal == 77 {
                    template & 0xffff
                } else {
                    template
                }
            );
            assert_eq!(
                cpu.read_u32_le(0x2070).unwrap(),
                if ordinal == 79 { 0 } else { 0x3000 }
            );
            assert_eq!(cpu.read_mem(0x2074, 8).unwrap(), [0; 8]);
            // Ordinary destruction retains caller storage and borrowed pointers.
            assert_eq!(
                drive(&mut cpu, &mut k, &mut d, entry(231), |pc, _| panic!(
                    "unexpected callback {pc:x}"
                )),
                0x2000
            );
            assert_ne!(cpu.read_u32_le(0x2000).unwrap(), 0);
        }
    }
    #[test]
    fn scalar_deleting_dialog_releases_only_its_cpp_storage() {
        let (mut cpu, mut k, mut d) = framework_setup();
        let template = k.heap.alloc_cpp(32).unwrap();
        let parent = k.heap.alloc_cpp(72).unwrap();
        let object = k.heap.alloc_cpp(124).unwrap();
        call(
            &mut cpu,
            &mut k,
            &mut d,
            "mfcce300.dll",
            "ord:78",
            &[object, template, parent],
        );
        let alias = "__PocketHLE_MFC_Class:CDialog:1";
        let thunk = pocket_kernel::Thunk {
            thunk_va: k.dynamic_exports[&1][alias],
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: pocket_pe::ImportBinding::Name(alias.into()),
            friendly_name: None,
        };
        cpu.write_arg(0, object).unwrap();
        cpu.write_arg(1, 1).unwrap();
        assert_eq!(
            drive(&mut cpu, &mut k, &mut d, thunk, |pc, _| panic!(
                "unexpected callback {pc:x}"
            )),
            object
        );
        assert_eq!(k.heap.msize(object), None);
        assert_eq!(k.heap.msize(template), Some(32));
        assert_eq!(k.heap.msize(parent), Some(72));
        k.heap.free(template);
        k.heap.free(parent);
    }
}
