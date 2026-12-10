//! Architecture recovery for reconstructed CE ROM modules with a stale COFF tag.
use super::{machine, parse_wince_pe, pe_parser_input, subsystem, LoadError};
use byteorder::{ByteOrder, LittleEndian};
use goblin::pe::PE;

/// Determine the execution architecture without changing the source PE header.
/// Ordinary images retain their declared architecture. A MIPS-tagged CE dump is
/// recognized as ARM only when its complete packed exception table describes
/// executable file-backed functions and their code corroborates the ARM ABI.
pub fn file_machine(bytes: &[u8]) -> Result<u16, LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    Ok(effective_machine(bytes, &pe))
}

fn file_range<'a>(
    bytes: &'a [u8],
    pe: &PE<'_>,
    rva: u32,
    size: u32,
    executable: bool,
) -> Option<&'a [u8]> {
    let section = pe.sections.iter().find(|section| {
        rva.checked_sub(section.virtual_address)
            .is_some_and(|offset| {
                (!executable || section.characteristics & 0x2000_0000 != 0)
                    && offset.checked_add(size).is_some_and(|end| {
                        end <= section.size_of_raw_data.min(section.virtual_size)
                    })
            })
    })?;
    let start = section
        .pointer_to_raw_data
        .checked_add(rva - section.virtual_address)? as usize;
    bytes.get(start..start.checked_add(size as usize)?)
}

pub(super) fn effective_machine(bytes: &[u8], pe: &PE<'_>) -> u16 {
    let declared = pe.header.coff_header.machine;
    if pe.is_64 || declared != machine::MIPS_R4000 {
        return declared;
    }
    recovered_arm_machine(bytes, pe).unwrap_or(declared)
}

fn recovered_arm_machine(bytes: &[u8], pe: &PE<'_>) -> Option<u16> {
    let optional = pe.header.optional_header.as_ref()?;
    if optional.windows_fields.subsystem != subsystem::WINDOWS_CE_GUI {
        return None;
    }
    // IMAGE_CE_RUNTIME_FUNCTION_ENTRY, CE 4+: BeginAddress plus packed
    // PrologLen:8, FuncLen:22, ThirtyTwoBit:1, ExceptionFlag:1. Genuine MIPS
    // runtime records have five DWORDs and must not be reinterpreted as ARM.
    // https://learn.microsoft.com/en-us/previous-versions/windows/embedded/ms879748(v=msdn.10)
    let directory = optional.data_directories.get_exception_table()?;
    if directory.size == 0 || directory.size % 8 != 0 || directory.size > 1024 * 1024 {
        return None;
    }
    let table = file_range(bytes, pe, directory.virtual_address, directory.size, false)?;
    let base = u32::try_from(optional.windows_fields.image_base).ok()?;
    let entry = optional.standard_fields.address_of_entry_point;
    let mut previous_begin = None;
    let mut evidence = false;
    let mut entry_thumb = false;
    let mut padding = false;
    for record in table.chunks_exact(8) {
        let begin = LittleEndian::read_u32(&record[..4]);
        let packed = LittleEndian::read_u32(&record[4..]);
        if begin == 0 && packed == 0 {
            padding = true;
            continue;
        }
        let arm = packed & (1 << 30) != 0;
        let width = if arm { 4 } else { 2 };
        let length = (packed >> 8) & 0x003f_ffff;
        let rva = begin.checked_sub(base)?;
        let size = length.checked_mul(width)?;
        let end = rva.checked_add(size)?;
        if padding
            || length == 0
            || (packed & 255) > length
            || begin % width != 0
            || previous_begin.is_some_and(|previous| rva <= previous)
        {
            return None;
        }
        let code = file_range(bytes, pe, rva, size, true)?;
        previous_begin = Some(rva);
        if u64::from(rva) <= entry && entry < u64::from(end) {
            entry_thumb = !arm;
        }
        // Corroboration, not a stand-alone opcode guess: these must be starts
        // of functions described by the fully validated table above.
        if arm && code.len() >= 4 {
            let first = LittleEndian::read_u32(&code[..4]);
            evidence |= first & 0xffff_0000 == 0xe92d_0000 && first & 0x4000 != 0
                || first == 0xe52d_e004
                || (code.len() >= 8
                    && first & 0xffff_f000 == 0xe3a0_0000
                    && LittleEndian::read_u32(&code[4..8]) == 0xe12f_ff1e);
        }
    }
    evidence.then_some(if entry_thumb {
        machine::THUMB
    } else {
        machine::ARM
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn put32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn reconstructed_ce() -> Vec<u8> {
        let mut bytes = vec![0; 0x600];
        bytes[..2].copy_from_slice(b"MZ");
        put32(&mut bytes, 0x3c, 0x80);
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        put16(&mut bytes, 0x84, machine::MIPS_R4000);
        put16(&mut bytes, 0x86, 2);
        put16(&mut bytes, 0x94, 224);
        put16(&mut bytes, 0x96, 0x102);
        let optional = 0x98;
        put16(&mut bytes, optional, 0x10b);
        for (offset, value) in [
            (16, 0x1000),
            (28, 0x10000),
            (32, 0x1000),
            (36, 0x200),
            (56, 0x3000),
            (60, 0x200),
            (72, 0x10000),
            (92, 16),
            (120, 0x2000),
            (124, 16),
        ] {
            put32(&mut bytes, optional + offset, value);
        }
        put16(&mut bytes, optional + 68, subsystem::WINDOWS_CE_GUI);
        for (index, name, rva, raw, flags) in [
            (0, b".text\0\0\0", 0x1000, 0x200, 0x6000_0020),
            (1, b".pdata\0\0", 0x2000, 0x400, 0x4000_0040),
        ] {
            let section = 0x178 + index * 40;
            bytes[section..section + 8].copy_from_slice(name);
            for (offset, value) in [(8, 0x200), (12, rva), (16, 0x200), (20, raw), (36, flags)] {
                put32(&mut bytes, section + offset, value);
            }
        }
        put32(&mut bytes, 0x200, 0xe92d_4010); // push {r4, lr}
        put32(&mut bytes, 0x210, 0xe3a0_0001); // mov r0, #1
        put32(&mut bytes, 0x214, 0xe12f_ff1e); // bx lr
        put32(&mut bytes, 0x400, 0x11000);
        put32(&mut bytes, 0x404, 0x4000_0401);
        put32(&mut bytes, 0x408, 0x11010);
        put32(&mut bytes, 0x40c, 0x4000_0200);
        bytes
    }

    #[test]
    fn reconstructed_arm_metadata_and_loader_agree_without_rewriting_the_file() {
        let bytes = reconstructed_ce();
        let original = bytes.clone();
        assert_eq!(file_machine(&bytes).unwrap(), machine::ARM);
        assert_eq!(crate::file_metadata(&bytes).unwrap().machine, machine::ARM);
        let image = crate::load_bytes(&bytes).unwrap();
        assert_eq!(image.machine, machine::ARM);
        assert_eq!(image.entry_va(), 0x11000);
        assert_eq!(bytes, original);

        let mut thumb_entry = bytes;
        put32(&mut thumb_entry, 0x98 + 16, 0x1010);
        put32(&mut thumb_entry, 0x40c, 0x0000_0200);
        assert_eq!(file_machine(&thumb_entry).unwrap(), machine::THUMB);
    }

    #[test]
    fn reconstructed_system_export_metadata_does_not_bind_unmapped_data() {
        let mut bytes = reconstructed_ce();
        put32(&mut bytes, 0x98 + 96, 0x2100);
        put32(&mut bytes, 0x98 + 100, 0x80);
        for (offset, value) in [
            (0x510, 1u32),
            (0x514, 1),
            (0x518, 1),
            (0x51c, 0x2150),
            (0x520, 0x2154),
            (0x524, 0x2158),
            (0x550, 0x2500),
            (0x554, 0x2160),
        ] {
            put32(&mut bytes, offset, value);
        }
        bytes[0x560..0x567].copy_from_slice(b"global\0");
        let names = crate::export_ordinals(&bytes).unwrap();
        assert_eq!(names.get(&1).map(String::as_str), Some("global"));
        let image = crate::load_bytes(&bytes).unwrap();
        assert!(crate::export_forwarders(&image, &bytes).is_err());

        // Metadata still rejects impossible addresses, missing targets,
        // dangling name ordinals and malformed forwarders.
        for (offset, value) in [(0x550, u32::MAX), (0x550, 0), (0x558, 1), (0x550, 0x2170)] {
            let mut invalid = bytes.clone();
            put32(&mut invalid, offset, value);
            assert!(
                crate::export_ordinals(&invalid).is_err(),
                "offset {offset:#x}"
            );
        }
    }

    #[test]
    fn a_missing_external_codeview_record_does_not_prevent_ce_loading() {
        let mut bytes = reconstructed_ce();
        let optional = 0x98;
        put32(&mut bytes, optional + 96 + 6 * 8, 0x2040);
        put32(&mut bytes, optional + 100 + 6 * 8, 28);
        put32(&mut bytes, 0x440 + 12, 2);
        put32(&mut bytes, 0x440 + 16, 104);
        put32(&mut bytes, 0x440 + 24, 0x2000);
        let original = bytes.clone();
        let image = crate::load_bytes(&bytes).unwrap();
        assert_eq!(image.entry_va(), 0x11000);
        assert_eq!(bytes, original);
    }

    #[test]
    fn fixed_ce_rom_sections_keep_separate_ram_data_without_mapping_a_hole() {
        let mut bytes = reconstructed_ce();
        put16(&mut bytes, 0x84, machine::ARM);
        put16(&mut bytes, 0x86, 3);
        put32(&mut bytes, 0x98 + 28, 0x0300_0000);
        bytes.resize(0x800, 0);
        bytes[0x1c8..0x1d0].copy_from_slice(b".data\0\0\0");
        for (offset, value) in [
            (8, 0x1000u32),
            (12, 0xfe80_0000),
            (16, 0x200),
            (20, 0x600),
            (36, 0xc000_0040),
        ] {
            put32(&mut bytes, 0x1c8 + offset, value);
        }
        let mut image = crate::load_bytes(&bytes).unwrap();
        assert_eq!(
            image.section_mappings_at(image.image_base, true).unwrap(),
            [
                (0x0300_1000, 0x1000),
                (0x0300_2000, 0x1000),
                (0x0180_0000, 0x1000)
            ]
        );
        assert!(image.section_mappings_at(image.image_base, false).is_err());
        assert!(image.section_mappings_at(0x0400_0000, true).is_err());

        // A split ROM export can retain the original relocation directory
        // header after the unmapped tail has been left out of the extraction.
        put16(&mut bytes, 0x96, 0x2002);
        let relocation_directory = 0x98 + 96 + 5 * 8;
        put32(&mut bytes, relocation_directory, image.size_of_image);
        put32(&mut bytes, relocation_directory + 4, 12);
        let preferred = image.image_base;
        assert!(!crate::runtime_module_has_relocations(&image, &bytes).unwrap());
        assert!(crate::prepare_runtime_module(&mut image, &bytes, preferred).is_ok());
        assert!(
            crate::prepare_runtime_module(&mut image.clone(), &bytes, preferred + 0x10000).is_err()
        );

        // Missing bytes inside the image still fail relocation.
        let mut malformed = bytes.clone();
        put32(&mut malformed, relocation_directory, 0x2ffc);
        assert!(crate::runtime_module_has_relocations(&image, &malformed).unwrap());
        assert!(
            crate::prepare_runtime_module(&mut image.clone(), &malformed, preferred + 0x10000)
                .is_err()
        );

        // The same dangling directory in an ordinary DLL stays malformed.
        let mut ordinary = bytes;
        put32(&mut ordinary, 0x1c8 + 12, 0x3000);
        put32(&mut ordinary, 0x98 + 56, 0x4000);
        put32(&mut ordinary, relocation_directory, 0x4000);
        let ordinary_image = crate::load_bytes(&ordinary).unwrap();
        assert!(crate::runtime_module_has_relocations(&ordinary_image, &ordinary).unwrap());

        image.sections[2].characteristics |= 0x2000_0000;
        assert!(image.section_mappings_at(image.image_base, true).is_err());
        image.sections[2].characteristics &= !0x2000_0000;
        image.sections[2].virtual_address = 0x2000;
        assert!(
            image.section_mappings_at(image.image_base, true).is_err(),
            "overlapping sections"
        );
        image.sections[2].virtual_address = 0xffff_f000;
        image.sections[2].virtual_size = 0x2000;
        assert!(
            image.section_mappings_at(image.image_base, true).is_err(),
            "RAM reaches ROM base"
        );
        image.sections[2].virtual_size = u32::MAX;
        assert!(image.section_mappings_at(image.image_base, true).is_err());
    }

    #[test]
    fn cerom_restores_the_runtime_data_section_and_its_bindings() {
        let mut bytes = reconstructed_ce();
        put16(&mut bytes, 0x84, machine::ARM);
        put32(&mut bytes, 0x98 + 28, 0x0300_0000);
        put32(&mut bytes, 0x98 + 56, 0x5000);
        let mut image = crate::load_bytes(&bytes).unwrap();
        image.sections.extend([
            crate::LoadedSection {
                name: ".data".into(),
                virtual_address: 0x3000,
                virtual_size: 0x100,
                characteristics: 0xc0000040,
                data: vec![0x42; 0x100],
            },
            crate::LoadedSection {
                name: ".cerom".into(),
                virtual_address: 0x4000,
                virtual_size: 0x68,
                characteristics: 0x42000040,
                data: [
                    0x31524543u32,
                    1,
                    0x18,
                    1,
                    0x2c,
                    0x44,
                    0x100,
                    0x3000,
                    0x100,
                    0,
                    0x0180_0000,
                    0xc0000040,
                    0,
                    0,
                    0,
                    0xc0000040,
                    0x100,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0x4000,
                ]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect(),
            },
        ]);
        image.imports.push(crate::ImportSymbol {
            dll: "coredll.dll".into(),
            binding: crate::ImportBinding::Ordinal(1),
            iat_va: 0x0300_3004,
        });
        image.exports.insert("global".into(), 0x3010);

        crate::cerom::apply_fixed_sections(&mut image).unwrap();
        assert_eq!(image.imports.last().unwrap().iat_va, 0x0180_0004);
        assert_eq!(image.exports["global"], 0xfe80_0010);
        assert!(image
            .section_mappings_at(image.image_base, true)
            .unwrap()
            .contains(&(0x0180_0000, 0x1000)));
        assert_eq!(image.sections[image.sections.len() - 2].data[0], 0x42);
    }

    #[test]
    fn absent_malformed_or_non_arm_metadata_preserves_declared_machine() {
        let bytes = reconstructed_ce();
        for (offset, value) in [
            (0x98 + 124, 0),           // No table: an opcode alone is insufficient.
            (0x98 + 124, 15),          // Incomplete record.
            (0x98 + 120, u32::MAX),    // Outside the file.
            (0x178 + 36, 0x4000_0040), // Functions in non-executable data.
            (0x400, 0x12000),          // Function begins in the table itself.
            (0x404, 0x7fff_ff01),      // Length outside executable bounds.
            (0x404, 0x4000_0405),      // Prologue exceeds function length.
            (0x408, 0x11000),          // Not strictly ordered.
            (0x40c, 0x4000_0000),      // Requires extended metadata, not inferred.
            (0x98 + 68, 3),            // Not a CE GUI image.
        ] {
            let mut changed = bytes.clone();
            put32(&mut changed, offset, value);
            assert_eq!(
                file_machine(&changed).unwrap(),
                machine::MIPS_R4000,
                "offset {offset:#x}"
            );
        }
        let mut mips = bytes;
        // Genuine five-DWORD MIPS runtime-function record, even with ARM-like
        // bytes in .text: addresses are not packed ARM function descriptors.
        put32(&mut mips, 0x98 + 124, 20);
        for (index, value) in [0x11000, 0x11010, 0, 0, 0x11004].into_iter().enumerate() {
            put32(&mut mips, 0x400 + index * 4, value);
        }
        assert_eq!(file_machine(&mips).unwrap(), machine::MIPS_R4000);
        assert_eq!(
            crate::load_bytes(&mips).unwrap().machine,
            machine::MIPS_R4000
        );
        // Two MIPS records are 40 bytes, also divisible by eight. Reject by
        // structure/ranges, not just by the different record width.
        put32(&mut mips, 0x98 + 124, 40);
        for (index, value) in [0x11010, 0x11018, 0, 0, 0x11010].into_iter().enumerate() {
            put32(&mut mips, 0x414 + index * 4, value);
        }
        assert_eq!(file_machine(&mips).unwrap(), machine::MIPS_R4000);

        let mut no_code_evidence = reconstructed_ce();
        no_code_evidence[0x200..0x400].fill(0);
        assert_eq!(
            file_machine(&no_code_evidence).unwrap(),
            machine::MIPS_R4000
        );

        let mut ordinary_arm = reconstructed_ce();
        put16(&mut ordinary_arm, 0x84, machine::ARM);
        put32(&mut ordinary_arm, 0x98 + 124, 15);
        assert_eq!(file_machine(&ordinary_arm).unwrap(), machine::ARM);
    }
}
