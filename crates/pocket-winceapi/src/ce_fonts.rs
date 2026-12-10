//! Process-owned TrueType resources and guest font-enumeration callbacks.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{
    gdi::{Font, FontEnumFrame, GdiObject},
    text, DispatchOutcome, GuestCallFrame, KernelError,
};
const RECORD_SIZE: u32 = 284 + 76;
pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler("coredll.dll", "AddFontResourceW", add);
    d.register_handler("coredll.dll", "RemoveFontResourceW", remove);
    d.register_handler("coredll.dll", "EnumFontFamiliesW", enumerate);
    d.register_handler("coredll.dll", "EnumFontsW", enumerate);
    d.register_handler("coredll.dll", "EnumFontFamiliesExW", enumerate);
    d.register_handler("coredll.dll", "TranslateCharsetInfo", translate_charset);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn translates_code_page_and_font_signature_without_treating_unicode_as_a_charset() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        for (source, mode) in [(1252, 2), (0x1600, 3)] {
            cpu.write_mem(0x1600, &1u64.to_le_bytes()).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "TranslateCharsetInfo",
                    &[source, 0x1700, mode]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_u32_le(0x1700).unwrap(), 0);
            assert_eq!(cpu.read_u32_le(0x1704).unwrap(), 1252);
            assert_eq!(cpu.read_u32_le(0x1718).unwrap(), 1);
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "TranslateCharsetInfo",
                &[1200, 0x1700, 2]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1704).unwrap(), 1252);
    }

    #[test]
    fn extended_enumeration_filters_charset_and_returns_real_extended_records() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        cpu.write_mem(0x1000, &[0; 92]).unwrap();
        let mut logical = Font::new(-16).logfont;
        put_text(&mut logical[28..], "Arial");
        cpu.write_mem(0x1000, &logical).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x1234).unwrap();
        let result = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "EnumFontFamiliesExW",
            &[pocket_kernel::gdi::GDI_SCREEN_DC, 0x1000, 0x6000, 0x9876, 0],
        );
        assert_eq!(result, DispatchOutcome::JumpTo(0x6000));
        let pointer = cpu.read_reg(ArmReg::R0).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), pointer + 348);
        assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), 0x9876);
        assert_eq!(cpu.read_mem(pointer + 23, 1).unwrap(), [0]);
        assert_eq!(cpu.read_u32_le(pointer + 284).unwrap(), 0x00650057); // Western
        assert_ne!(cpu.read_u32_le(pointer + 440).unwrap() & 1, 0);
        assert!(kernel.gdi.font_enum_frames[0]
            .records
            .iter()
            .all(|record| record.len() == 448 && record[23] == 0));
        assert_eq!(kernel.gdi.font_enum_frames[0].records.len(), 4);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "EnumFontFamiliesExW",
                &[0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.gdi.font_enum_frames.is_empty());
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
        assert_eq!(kernel.heap.alloc(448), Some(pointer));
        kernel.heap.free(pointer);
        for (pointer, flags) in [(0, 0), (0x1000, 1)] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "EnumFontFamiliesExW",
                    &[pocket_kernel::gdi::GDI_SCREEN_DC, pointer, 0x6000, 0, flags]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert!(kernel.gdi.font_enum_frames.is_empty());
        }
        logical[23] = 250; // No fabricated coverage for an unsupported charset.
        cpu.write_mem(0x1000, &logical).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "EnumFontFamiliesExW",
                &[pocket_kernel::gdi::GDI_SCREEN_DC, 0x1000, 0x6000, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
    }

    #[test]
    fn registration_uses_guest_identity_and_can_be_removed_after_source_deletion() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let directory = tempfile::tempdir().unwrap();
        let font = directory.path().join("Resource.ttf");
        std::fs::write(
            &font,
            include_bytes!("../../pocket-kernel/assets/fonts/LiberationSerif-Regular.ttf"),
        )
        .unwrap();
        kernel.vfs.mount("/", directory.path());
        for (name, expected) in [("/Resource.ttf", 1u32), ("/RESOURCE.TTF", 1u32)] {
            cpu.write_mem(
                0x1000,
                &name
                    .encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let api = if name == "/Resource.ttf" {
                "AddFontResourceW"
            } else {
                "RemoveFontResourceW"
            };
            if api == "RemoveFontResourceW" {
                std::fs::remove_file(&font).unwrap();
            }
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    api,
                    &[0x1000]
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
        assert!(kernel.gdi.installed_fonts.is_empty());
        assert_eq!(kernel.gdi.installed_font_bytes, 0);
    }

    #[test]
    fn ce_fonts_remove_one_registration_at_a_time() {
        let (mut cpu, mut k, mut d) = setup();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("font.ttf"),
            include_bytes!("../../pocket-kernel/assets/fonts/LiberationSerif-Regular.ttf"),
        )
        .unwrap();
        k.vfs.mount("/", dir.path());
        cpu.write_mem(
            0x1000,
            &"/font.ttf"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let mut invoke = |api| call(&mut cpu, &mut k, &mut d, "coredll.dll", api, &[0x1000]);
        for _ in 0..2 {
            assert_eq!(invoke("AddFontResourceW"), DispatchOutcome::ReturnedR0(1));
        }
        for expected in [1, 1, 0] {
            assert_eq!(
                invoke("RemoveFontResourceW"),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
        assert!(k.gdi.installed_fonts.is_empty());
        assert_eq!(k.gdi.installed_font_bytes, 0);
    }

    #[test]
    fn ce_fonts_real_resource_is_selected_and_enum_stops_on_zero() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("font.ttf"),
            include_bytes!("../../pocket-kernel/assets/fonts/LiberationSerif-Regular.ttf"),
        )
        .unwrap();
        k.vfs.mount("\\", dir.path());
        cpu.write_mem(
            0x1000,
            &"\\font.ttf"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "AddFontResourceW",
                &[0x1000]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(k.vfs.open_handles().is_empty());
        let resource = &k.gdi.installed_fonts[0];
        let family = resource.family.clone();
        let mut font = Font::new(-16);
        put_text(&mut font.logfont[28..], &family);
        let handle = k.gdi.create_logfont(font);
        assert!(text::selected(&k.gdi, handle).unwrap().resource.is_some());
        cpu.write_reg(ArmReg::Lr, 0x1234).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "EnumFontFamiliesW",
                &[pocket_kernel::gdi::GDI_SCREEN_DC, 0, 0x6000, 0x9876]
            ),
            DispatchOutcome::JumpTo(0x6000)
        );
        let ptr = cpu.read_reg(ArmReg::R0).unwrap();
        assert_eq!(cpu.read_reg(ArmReg::R3).unwrap(), 0x9876);
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), ptr + 284);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "EnumFontFamiliesW",
                &[0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(k.gdi.font_enum_frames.is_empty());
        assert_eq!(cpu.read_reg(ArmReg::Lr).unwrap(), 0x1234);
        assert!(pocket_kernel::gdi::GdiState::new()
            .installed_fonts
            .is_empty());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "EnumFontFamiliesW",
                &[pocket_kernel::gdi::GDI_SCREEN_DC, 0, 0x6000, 0]
            ),
            DispatchOutcome::JumpTo(0x6000)
        );
        let scratch = cpu.read_reg(ArmReg::R0).unwrap();
        assert!(cpu.read_u32_le(scratch + 348).unwrap() > 16);
        k.main_thread.exit_code = Some(0);
        k.reclaim_finished_stacks(&mut cpu).unwrap();
        assert!(k.gdi.font_enum_frames.is_empty());
        assert_eq!(k.heap.alloc(RECORD_SIZE), Some(scratch));
        k.heap.free(scratch);
        k.record_process_exit(0);
        assert!(k.gdi.installed_fonts.is_empty());
        assert!(k.gdi.font_enum_frames.is_empty());
        assert!(text::selected(&k.gdi, handle).unwrap().resource.is_none());
        assert_eq!(k.heap.alloc(RECORD_SIZE), Some(scratch));
    }
    #[test]
    fn ce_fonts_invalid_resource_does_not_mutate_table_or_leak_file() {
        let (mut cpu, mut k, mut d) = setup();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.ttf"), b"invalid").unwrap();
        k.vfs.mount("\\", dir.path());
        cpu.write_mem(
            0x1000,
            &"\\bad.ttf"
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "AddFontResourceW",
                &[0x1000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(k.gdi.installed_fonts.is_empty());
        assert!(k.vfs.open_handles().is_empty());
    }
}
fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn add(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let result = (|| {
        let path = crate::ce_shortcut::text(ctx, p, 260)?;
        let size = ctx.kernel.vfs.file_information(&path)?.size;
        let source = std::path::PathBuf::from(ctx.kernel.vfs.guest_path_key(&path));
        if size == 0 || size > 8 * 1024 * 1024 {
            return Err(13);
        }
        let file = ctx.kernel.vfs.open_file(&path, 1, 1, 3, false, 0)?;
        let mut bytes = vec![0; size as usize];
        let mut offset = 0;
        while offset < bytes.len() {
            match ctx.kernel.vfs.read(file.handle, &mut bytes[offset..]) {
                Some(n) if n != 0 => offset += n,
                _ => break,
            }
        }
        ctx.kernel.vfs.close(file.handle);
        if offset != bytes.len() {
            return Err(13);
        }
        let fonts = text::parse_resources(bytes).ok_or(13u32)?;
        let count = fonts.len();
        let bytes = size as usize * count;
        if ctx.kernel.gdi.installed_font_bytes.saturating_add(bytes) > 32 * 1024 * 1024
            || ctx.kernel.gdi.installed_fonts.len() + count > 64
        {
            return Err(8);
        }
        ctx.kernel.gdi.install_fonts(source, fonts, bytes);
        Ok(count as u32)
    })();
    match result {
        Ok(n) => Ok(DispatchOutcome::ReturnedR0(n)),
        Err(e) => fail(ctx, e),
    }
}
fn remove(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let path = match crate::ce_shortcut::text(ctx, ptr, 260) {
        Ok(path) => path,
        Err(error) => return fail(ctx, error),
    };
    let source = std::path::PathBuf::from(ctx.kernel.vfs.guest_path_key(&path));
    let removed = ctx.kernel.gdi.remove_fonts(&source);
    Ok(DispatchOutcome::ReturnedR0(u32::from(removed)))
}

fn put_text(out: &mut [u8], value: &str) {
    let limit = out.len() / 2 - 1;
    for (i, c) in value.encode_utf16().take(limit).enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&c.to_le_bytes());
    }
}
fn record(font: Font, full: &str, style: &str) -> Vec<u8> {
    let mut out = vec![0; RECORD_SIZE as usize];
    out[..92].copy_from_slice(&font.logfont);
    put_text(&mut out[92..220], full);
    put_text(&mut out[220..284], style);
    out[284..].copy_from_slice(&text::new_metrics_w(&font));
    out
}
// OS/2 ulCodePageRange1 bits and their WinCE charset identities.
const CHARSETS: &[(u8, u8, u32, &str)] = &[
    (0, 0, 1252, "Western"),
    (1, 238, 1250, "Central European"),
    (2, 204, 1251, "Cyrillic"),
    (3, 161, 1253, "Greek"),
    (4, 162, 1254, "Turkish"),
    (5, 177, 1255, "Hebrew"),
    (6, 178, 1256, "Arabic"),
    (7, 186, 1257, "Baltic"),
    (8, 163, 1258, "Vietnamese"),
    (16, 222, 874, "Thai"),
    (17, 128, 932, "Japanese"),
    (18, 134, 936, "Chinese GB2312"),
    (19, 129, 949, "Hangul"),
    (20, 136, 950, "Chinese Big5"),
    (21, 130, 1361, "Johab"),
    (29, 77, 10000, "Macintosh"),
    (30, 255, 437, "OEM"),
    (31, 2, 42, "Symbol"),
];

fn translate_charset(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    let signature = if flags == 3 && crate::guest_memory::access(ctx, source, 8, Prot::READ)? {
        ctx.cpu.read_u32_le(source)? as u64 | (ctx.cpu.read_u32_le(source + 4)? as u64) << 32
    } else {
        0
    };
    let charset = CHARSETS
        .iter()
        .find(|&&(bit, charset, code_page, _)| match flags {
            1 => source == u32::from(charset),
            2 => source == code_page,
            3 => signature == 1u64 << bit,
            _ => false,
        });
    if let Some(&(bit, charset, code_page, _)) = charset {
        if crate::guest_memory::access(ctx, output, 32, Prot::WRITE)? {
            let mut result = [0; 32];
            result[..4].copy_from_slice(&u32::from(charset).to_le_bytes());
            result[4..8].copy_from_slice(&code_page.to_le_bytes());
            result[24..28].copy_from_slice(&(1u32 << bit).to_le_bytes());
            ctx.cpu.write_mem(output, &result)?;
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
    }
    // UTF-16 (1200) is an encoding, with no associated GDI font charset.
    crate::coredll::set_thread_error(ctx, 87);
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn extended_records(
    records: &mut Vec<Vec<u8>>,
    mut font: Font,
    full: &str,
    style: &str,
    signature: [u32; 6],
    charset: u8,
) {
    for &(bit, identity, _, script) in CHARSETS {
        if (charset != 1 && charset != identity) || signature[4] & (1 << bit) == 0 {
            continue;
        }
        font.logfont[23] = identity;
        let basic = record(font.clone(), full, style);
        let mut extended = vec![0; 448]; // ENUMLOGFONTEXW + NEWTEXTMETRICEXW
        extended[..284].copy_from_slice(&basic[..284]);
        put_text(&mut extended[284..348], script);
        extended[348..424].copy_from_slice(&basic[284..]);
        for (bytes, value) in extended[424..].chunks_exact_mut(4).zip(signature) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
        records.push(extended);
    }
}

fn advance(
    ctx: &mut CallCtx<'_>,
    mut state: FontEnumFrame,
    last: u32,
) -> Result<DispatchOutcome, KernelError> {
    if state.next == state.records.len() || (state.next != 0 && last == 0) {
        ctx.kernel.heap.free(state.scratch);
        return Ok(DispatchOutcome::ReturnedR0(last));
    }
    let metrics_offset = if state.records[state.next].len() == 448 {
        348
    } else {
        284
    };
    ctx.cpu
        .write_mem(state.scratch, &state.records[state.next])?;
    state.next += 1;
    ctx.cpu.write_reg(ArmReg::R0, state.scratch)?;
    ctx.cpu
        .write_reg(ArmReg::R1, state.scratch + metrics_offset)?;
    ctx.cpu.write_reg(ArmReg::R2, 4)?; // TRUETYPE_FONTTYPE
    ctx.cpu.write_reg(ArmReg::R3, state.parameter)?;
    ctx.cpu.write_reg(ArmReg::Lr, state.thunk)?;
    let callback = state.callback;
    ctx.kernel.gdi.font_enum_frames.push(state);
    Ok(DispatchOutcome::JumpTo(callback))
}
fn enumerate(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    if let Some(index) = ctx.kernel.gdi.font_enum_frames.iter().rposition(|f| {
        f.thread == ctx.kernel.current_thread && f.thunk == ctx.thunk.thunk_va && f.frame.sp == sp
    }) {
        let state = ctx.kernel.gdi.font_enum_frames.remove(index);
        let last = ctx.cpu.read_reg(ArmReg::R0)?;
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip(state.frame.args)
        {
            ctx.cpu.write_reg(reg, value)?;
        }
        ctx.cpu.write_reg(ArmReg::Lr, state.frame.lr)?;
        return advance(ctx, state, last);
    }
    let dc = ctx.arg_u32(0)?;
    let family = ctx.arg_u32(1)?;
    let callback = ctx.arg_u32(2)?;
    let parameter = ctx.arg_u32(3)?;
    if !matches!(ctx.kernel.gdi.get(dc), Some(GdiObject::Dc(_))) {
        return fail(ctx, 6);
    }
    if callback == 0
        || ctx
            .cpu
            .check_guest_access(callback & !1, 2, Prot::EXEC)
            .is_err()
    {
        return fail(ctx, 87);
    }
    let extended = crate::import_name(ctx.thunk) == "EnumFontFamiliesExW";
    let charset = if extended {
        if family == 0 || ctx.arg_u32(4)? != 0 {
            return fail(ctx, 87);
        }
        let raw = match ctx.cpu.read_mem(family, 92) {
            Ok(raw) => raw,
            Err(error @ pocket_cpu::CpuError::ImageOutOfMemory { .. }) => return Err(error.into()),
            Err(_) => return fail(ctx, 87),
        };
        log::debug!(
            "EnumFontFamiliesExW charset={} pitch_family={} face={:?}",
            raw[23],
            raw[27],
            String::from_utf16_lossy(
                &raw[28..]
                    .chunks_exact(2)
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .take_while(|&c| c != 0)
                    .collect::<Vec<_>>()
            )
        );
        if raw[27] != 0 {
            return fail(ctx, 87);
        }
        raw[23]
    } else {
        1
    };
    let family = if family == 0 {
        None
    } else {
        let face = family.checked_add(if extended { 28 } else { 0 });
        match face.map(|p| crate::ce_shortcut::text(ctx, p, 32)) {
            Some(Ok(n)) => (!n.is_empty()).then_some(n),
            Some(Err(e)) => return fail(ctx, e),
            None => return fail(ctx, 87),
        }
    };
    let mut records = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for resource in &ctx.kernel.gdi.installed_fonts {
        if family
            .as_ref()
            .is_some_and(|name| !name.eq_ignore_ascii_case(&resource.family))
        {
            continue;
        }
        if !extended && family.is_none() && !seen.insert(resource.family.to_lowercase()) {
            continue;
        }
        let mut font = Font::new(-16);
        put_text(&mut font.logfont[28..], &resource.family);
        font.logfont[16..20].copy_from_slice(&u32::from(resource.weight).to_le_bytes());
        font.logfont[20] = u8::from(resource.italic);
        font.resource = Some(resource.font.clone());
        if extended {
            extended_records(
                &mut records,
                font,
                &resource.full_name,
                &resource.style,
                resource.signature,
                charset,
            );
        } else {
            records.push(record(font, &resource.full_name, &resource.style));
        }
        seen.insert(resource.family.to_lowercase());
    }
    for name in text::builtin_families() {
        if family
            .as_ref()
            .is_some_and(|f| !name.eq_ignore_ascii_case(f))
            || seen.contains(&name.to_lowercase())
        {
            continue;
        }
        let styles = [
            ("Regular", 400u32),
            ("Bold", 700),
            ("Italic", 400),
            ("Bold Italic", 700),
        ];
        for (index, (style, weight)) in styles.into_iter().enumerate() {
            if !extended && family.is_none() && index != 0 {
                continue;
            }
            let mut font = Font::new(-16);
            put_text(&mut font.logfont[28..], name);
            font.logfont[16..20].copy_from_slice(&weight.to_le_bytes());
            font.logfont[20] = u8::from(index >= 2);
            if extended {
                let signature = text::builtin_signature(&font);
                extended_records(&mut records, font, name, style, signature, charset);
            } else {
                records.push(record(font, name, style));
            }
        }
    }
    if records.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let DispatchOutcome::ReturnedR0(scratch) =
        crate::coredll::do_alloc(ctx, if extended { 448 } else { RECORD_SIZE })?
    else {
        unreachable!()
    };
    if scratch == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let frame = GuestCallFrame {
        args: [dc, ctx.arg_u32(1)?, callback, parameter],
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        sp,
    };
    advance(
        ctx,
        FontEnumFrame {
            thread: ctx.kernel.current_thread,
            thunk: ctx.thunk.thunk_va,
            frame,
            callback,
            parameter,
            scratch,
            records,
            next: 0,
        },
        0,
    )
}
