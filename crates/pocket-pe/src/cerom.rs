//! Split-address XIP sections from the CER1 extension of wince-extractor.
use crate::{machine, subsystem, LoadError, LoadedImage};
use byteorder::{ByteOrder, LittleEndian};

const HEADER_BYTES: usize = 0x18;
const OBJECT_BYTES: usize = 0x2c;
const TOC_BYTES: usize = 0x24;

/// The PE parser has already resolved the logical RVAs in the import and
/// export tables. Move fixed writable sections to their ROM-assigned VAs
/// before reserving guest pages and binding the IAT.
pub(crate) fn apply_fixed_sections(image: &mut LoadedImage) -> Result<(), LoadError> {
    if image.subsystem != subsystem::WINDOWS_CE_GUI
        || !matches!(image.machine, machine::ARM | machine::THUMB)
    {
        return Ok(());
    }
    let Some(metadata) = image
        .sections
        .iter()
        .find(|section| section.name == ".cerom")
    else {
        return Ok(());
    };
    let data = &metadata.data;
    if !data.starts_with(b"CER1") {
        return Ok(());
    }
    let invalid = || LoadError::SectionOob("invalid CER1 ROM section metadata".into());
    let header = data.get(..HEADER_BYTES).ok_or_else(invalid)?;
    let word = |bytes: &[u8], offset| LittleEndian::read_u32(&bytes[offset..offset + 4]);
    let count = word(header, 12) as usize;
    let table_end = count
        .checked_mul(OBJECT_BYTES)
        .and_then(|bytes| HEADER_BYTES.checked_add(bytes))
        .ok_or_else(invalid)?;
    let toc = word(header, 20) as usize;
    if word(header, 4) != 1
        || word(header, 8) as usize != HEADER_BYTES
        || word(header, 16) as usize != OBJECT_BYTES
        || toc < table_end
        || toc
            .checked_add(TOC_BYTES)
            .is_none_or(|end| end > data.len())
    {
        return Err(invalid());
    }
    let mut moves = Vec::new();
    for record in data[HEADER_BYTES..table_end].chunks_exact(OBJECT_BYTES) {
        let size = word(record, 0);
        let source = word(record, 4);
        let address = word(record, 16);
        let runtime_rva = address.wrapping_sub(image.image_base);
        // Only the distinct writable RAM section of a fixed ROM module can
        // use the loader's split-address mapping. Overlay/shadow objects have
        // a separate contract and remain outside this path.
        if size == 0
            || address >= image.image_base
            || address == 0
            || word(record, 24) != 0
            || word(record, 20) & 0xa000_0000 != 0x8000_0000
        {
            continue;
        }
        let Some((index, _)) = image.sections.iter().enumerate().find(|(_, section)| {
            section.virtual_address == source
                && section.virtual_size == size
                && section.is_writable()
                && !section.is_executable()
        }) else {
            // Some extractions already use the correct RAM RVA.
            continue;
        };
        if moves.iter().any(|&(other, _, _, _)| other == index) {
            return Err(invalid());
        }
        moves.push((index, source, size, runtime_rva));
    }
    if moves.is_empty() {
        return Ok(());
    }
    for &(index, _, _, runtime_rva) in &moves {
        image.sections[index].virtual_address = runtime_rva;
    }
    let translate = |rva: u32| {
        moves
            .iter()
            .find_map(|&(_, source, size, runtime_rva)| {
                let offset = rva.checked_sub(source).filter(|&offset| offset < size)?;
                Some(runtime_rva.wrapping_add(offset))
            })
            .unwrap_or(rva)
    };
    for import in &mut image.imports {
        import.iat_va = image
            .image_base
            .wrapping_add(translate(import.iat_va.wrapping_sub(image.image_base)));
    }
    for rva in image.exports.values_mut() {
        *rva = translate(*rva);
    }
    for resource in &mut image.resources {
        resource.data_rva = translate(resource.data_rva);
    }
    Ok(())
}
