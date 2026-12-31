#![allow(clippy::chunks_exact_to_as_chunks)]
//! Loader for Windows CE / Windows Mobile PE32 executables.
//!
//! This is a *high-level emulation* loader: we load the image into a
//! flat virtual address space, build the import address table by
//! resolving each (DLL, ordinal-or-name) pair to a synthetic stub
//! address managed by [`pocket-kernel`], and apply base relocations if
//! the requested image base is not free.
//!
//! We intentionally do **not** apply low-level WinCE specific tricks
//! such as XIP-in-ROM mapping or per-process slot relocation: HLE
//! emulators run each game in its own private 32-bit address space, so
//! a single contiguous mapping is sufficient.

use std::collections::BTreeMap;
use std::path::Path;

use byteorder::{ByteOrder, LittleEndian};
use goblin::pe::{options::ParseOptions, PE};
use indexmap::IndexMap;
use thiserror::Error;

pub mod gizmondo;
pub mod icon;
pub use icon::{icon_from_pe_bytes, IconImage};

pub mod ansi;
mod architecture;
mod cerom;
mod panel;
mod sdl_gapi;
mod upx_metadata;
pub use architecture::file_machine;
pub mod resources;
pub mod typelib;
pub use resources::{collect_resources, ResourceEntry, ResourceKey};

pub mod machine {
    /// Legacy ARM (`IMAGE_FILE_MACHINE_ARM`). Used by Pocket PC 2002 / 2003
    /// and most Windows Mobile 5/6 binaries — typically ARMv4T or ARMv5TE.
    pub const ARM: u16 = 0x01c0;
    /// ARM with Thumb interworking (`IMAGE_FILE_MACHINE_THUMB`).
    /// CE images can still use an ARM entry stub with this machine tag.
    pub const THUMB: u16 = 0x01c2;
    /// `IMAGE_FILE_MACHINE_ARMNT` — Windows Phone 8 / WinRT.
    pub const ARMNT: u16 = 0x01c4;
    pub const I386: u16 = 0x014c;
    pub const MIPS_R3000: u16 = 0x0162;
    pub const MIPS_R4000: u16 = 0x0166;
    pub const SH3: u16 = 0x01a2;
    pub const SH4: u16 = 0x01a6;
}

pub mod subsystem {
    pub const WINDOWS_GUI: u16 = 2;
    pub const WINDOWS_CE_GUI: u16 = 9;
}

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a PE: {0}")]
    NotPe(String),
    #[error("unsupported machine: 0x{0:04x}")]
    UnsupportedMachine(u16),
    #[error("unsupported subsystem: {0}")]
    UnsupportedSubsystem(u16),
    #[error("section out of bounds: {0}")]
    SectionOob(String),
    #[error("malformed import directory: {0}")]
    BadImports(String),
}

/// One imported symbol from a foreign DLL.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportSymbol {
    /// DLL name as written in the import directory (e.g. `COREDLL.dll`).
    pub dll: String,
    /// Either an exported name or an ordinal.
    pub binding: ImportBinding,
    /// Address in the image's virtual address space at which the
    /// resolved function address must be written before code is run.
    pub iat_va: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ImportBinding {
    Name(String),
    Ordinal(u16),
}

impl ImportBinding {
    pub fn to_string_short(&self) -> String {
        match self {
            ImportBinding::Name(n) => n.clone(),
            ImportBinding::Ordinal(o) => format!("ord {o}"),
        }
    }
}

/// One section that has been laid out in the emulated address space.
#[derive(Debug, Clone)]
pub struct LoadedSection {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub characteristics: u32,
    pub data: Vec<u8>,
}

impl LoadedSection {
    pub fn is_executable(&self) -> bool {
        // IMAGE_SCN_MEM_EXECUTE
        (self.characteristics & 0x2000_0000) != 0
    }
    pub fn is_writable(&self) -> bool {
        // IMAGE_SCN_MEM_WRITE
        (self.characteristics & 0x8000_0000) != 0
    }
    pub fn is_readable(&self) -> bool {
        // IMAGE_SCN_MEM_READ
        (self.characteristics & 0x4000_0000) != 0
    }
}

/// A fully laid-out image ready to be mapped into the emulator.
#[derive(Debug, Clone)]
pub struct LoadedImage {
    pub source_path: String,
    pub machine: u16,
    pub subsystem: u16,
    /// Minimum subsystem version requested by the PE, used by GetProcessVersion.
    pub subsystem_version: (u16, u16),
    /// Cached before section payloads are transferred to the CPU pager.
    pub ce_entry_thumb: Option<bool>,
    pub image_base: u32,
    pub size_of_image: u32,
    /// Primary-thread stack reservation from the PE optional header.
    pub stack_reserve: u32,
    pub entry_point: u32,
    pub sections: Vec<LoadedSection>,
    /// Imports keyed by (dll lower-cased, binding) so callers can build
    /// the IAT stub map.
    pub imports: Vec<ImportSymbol>,
    /// Named exports mapped to RVAs. Executables may export embedded libraries.
    pub exports: IndexMap<String, u32>,
    /// Flat list of `.rsrc` directory entries. Empty if the image
    /// has no resource section.
    pub resources: Vec<ResourceEntry>,
    /// CLR metadata for a managed PE image. Native WinCE games do not
    /// have this directory; .NET Compact Framework assemblies do.
    pub managed_runtime: Option<String>,
}

fn is_resolution_flag(r: &ResourceEntry) -> bool {
    r.size >= 2
        && matches!(&r.ty, ResourceKey::Name(s) if s == "CEUX")
        && matches!(&r.name, ResourceKey::Name(s) if s == "HI_RES_AWARE")
}

fn native_arm(machine: u16, managed: bool) -> bool {
    !managed && matches!(machine, machine::ARM | machine::THUMB | machine::ARMNT)
}

impl LoadedImage {
    /// True for native ARM or Thumb executables, excluding managed stubs.
    pub fn is_native_arm(&self) -> bool {
        native_arm(self.machine, self.managed_runtime.is_some())
    }

    /// Estimate a WVGA layout from native ARM code before paging sections.
    pub fn likely_wvga(&self) -> bool {
        panel::likely_wvga(
            self.machine,
            self.subsystem,
            self.entry_point,
            self.managed_runtime.is_some(),
            self.sections
                .iter()
                .filter(|s| s.characteristics & 0x2000_0000 != 0)
                .map(|s| (s.virtual_address, s.data.as_slice())),
        )
    }

    /// Read the Windows Mobile native-resolution flag before paging the sections.
    pub fn high_resolution_aware(&self) -> bool {
        self.resources
            .iter()
            .filter(|r| is_resolution_flag(r))
            .any(|r| {
                self.sections.iter().any(|section| {
                    let Some(offset) = r.data_rva.checked_sub(section.virtual_address) else {
                        return false;
                    };
                    section
                        .data
                        .get(offset as usize..)
                        .is_some_and(|bytes| bytes.starts_with(&[1, 0]))
                })
            })
    }

    /// Page mappings for a runtime DLL. Fixed CE ROM modules may keep writable
    /// data below their code base, represented by a wrapping 32-bit RVA. Such
    /// data retains its preferred VA; relocatable/non-CE images keep ordinary
    /// SizeOfImage bounds. No virtual hole is allocated between ROM and RAM.
    pub fn section_mappings_at(
        &self,
        base: u32,
        fixed_rom: bool,
    ) -> Result<Vec<(u32, u32)>, LoadError> {
        let invalid = || LoadError::SectionOob("invalid runtime section layout".into());
        let mut mappings = Vec::with_capacity(self.sections.len());
        for section in &self.sections {
            let size = section.virtual_size.max(section.data.len() as u32);
            let aligned = size.checked_add(0xfff).ok_or_else(invalid)? & !0xfff;
            let ordinary = section
                .virtual_address
                .checked_add(size)
                .is_some_and(|end| end <= self.size_of_image);
            let address = if ordinary {
                base.checked_add(section.virtual_address)
                    .ok_or_else(invalid)?
            } else if fixed_rom
                && base == self.image_base
                && self.subsystem == subsystem::WINDOWS_CE_GUI
                && matches!(self.machine, machine::ARM | machine::THUMB)
                && section.is_writable()
                && !section.is_executable()
                && base.checked_add(section.virtual_address).is_none()
            {
                let address = base.wrapping_add(section.virtual_address);
                if address.checked_add(aligned).is_none_or(|end| end > base) {
                    return Err(invalid());
                }
                address
            } else {
                return Err(invalid());
            };
            if address < 0x10000 || address & 0xfff != 0 || address.checked_add(aligned).is_none() {
                return Err(invalid());
            }
            mappings.push((address, aligned));
        }
        let mut ranges: Vec<_> = mappings
            .iter()
            .copied()
            .filter(|(_, size)| *size != 0)
            .collect();
        ranges.sort_unstable_by_key(|&(address, _)| address);
        if ranges
            .windows(2)
            .any(|pair| pair[0].0 + pair[0].1 > pair[1].0)
        {
            return Err(invalid());
        }
        Ok(mappings)
    }

    // Some legacy ARM linkers mark CE executables as Windows GUI. For that
    // ambiguous subsystem require a complete, ordered table of in-image VAs.
    fn ce_pdata(&self) -> Option<(u32, &[u8])> {
        if !matches!(self.machine, machine::ARM | machine::THUMB)
            || !matches!(
                self.subsystem,
                subsystem::WINDOWS_CE_GUI | subsystem::WINDOWS_GUI
            )
        {
            return None;
        }
        let section = self.sections.iter().find(|s| s.name == ".pdata")?;
        let data = &section.data[..(section.virtual_size as usize).min(section.data.len())];
        let count = data.chunks_exact(8).rposition(|r| r[..4] != [0; 4])? + 1;
        let records = &data[..count * 8];
        if self.subsystem == subsystem::WINDOWS_GUI {
            if data[records.len()..].iter().any(|&b| b != 0)
                || section.virtual_address.checked_add(records.len() as u32)? > self.size_of_image
            {
                return None;
            }
            let mut previous_end = self.image_base;
            for record in records.chunks_exact(8) {
                let (range, _) = self.ce_function_range(record)?;
                if range.start < previous_end {
                    return None;
                }
                previous_end = range.end;
            }
        }
        Some((section.virtual_address, records))
    }

    fn ce_function_range(&self, record: &[u8]) -> Option<(std::ops::Range<u32>, bool)> {
        let start = LittleEndian::read_u32(record) & !1;
        let packed = LittleEndian::read_u32(&record[4..]);
        let length = (packed >> 8) & 0x003f_ffff;
        let thumb = packed & (1 << 30) == 0;
        let end = start.checked_add(length * if thumb { 2 } else { 4 })?;
        (length != 0
            && (packed & 255) <= length
            && start >= self.image_base
            && end <= self.image_base.checked_add(self.size_of_image)?)
        .then_some((start..end, thumb))
    }

    /// Address and size of the legacy CE ARM function table after mapping.
    pub fn ce_function_table(&self, mapped_base: u32) -> Option<(u32, u32)> {
        let (rva, records) = self.ce_pdata()?;
        let address = mapped_base.checked_add(rva)?;
        let size = u32::try_from(records.len()).ok()?;
        address.checked_add(size)?;
        Some((address, size))
    }

    /// A Thumb-tagged CE image can still have an ARM entry point.
    pub fn ce_pdata_entry_uses_thumb(&self) -> Option<bool> {
        if let Some(value) = self.ce_entry_thumb {
            return Some(value);
        }
        if self.machine != machine::THUMB || self.entry_point == 0 {
            return None;
        }
        let entry = self.image_base.checked_add(self.entry_point & !1)?;
        let (_, records) = self.ce_pdata()?;
        records.chunks_exact(8).find_map(|record| {
            let (range, thumb) = self.ce_function_range(record)?;
            range.contains(&entry).then_some(thumb)
        })
    }

    pub fn entry_va(&self) -> u32 {
        let va = self.image_base.wrapping_add(self.entry_point);
        if self.machine == machine::THUMB || self.machine == machine::ARMNT {
            va | 1
        } else {
            va
        }
    }

    pub fn machine_name(&self) -> &'static str {
        machine_name(self.machine)
    }
}

pub fn machine_name(machine: u16) -> &'static str {
    match machine {
        machine::ARM => "ARM (legacy)",
        machine::THUMB => "ARM Thumb",
        machine::ARMNT => "ARMv7 Thumb-2 (ARMNT)",
        machine::I386 => "x86",
        machine::MIPS_R3000 | machine::MIPS_R4000 => "MIPS",
        machine::SH3 => "SH-3",
        machine::SH4 => "SH-4",
        _ => "unknown",
    }
}

/// Load a PE32 file from disk.
pub fn load_file(path: impl AsRef<Path>) -> Result<LoadedImage, LoadError> {
    let bytes = std::fs::read(path.as_ref())?;
    let mut img = load_bytes(&bytes)?;
    img.source_path = path.as_ref().display().to_string();
    Ok(img)
}

// A reconstructed CE ROM can retain a CodeView pointer into the original
// PE's external debug payload. Guest loading does not use CodeView. Keep
// the original bytes for resources and execution; clear only the optional
// debug directory in a private parser input when that payload is missing.
fn pe_parser_input(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    fn stale_debug(bytes: &[u8]) -> Option<usize> {
        use goblin::pe::header::{Header, SIZEOF_COFF_HEADER, SIZEOF_PE_MAGIC};

        let header = Header::parse(bytes).ok()?;
        let oh = header.optional_header?;
        if oh.standard_fields.magic != goblin::pe::optional_header::MAGIC_32
            || oh.windows_fields.subsystem != subsystem::WINDOWS_CE_GUI
        {
            return None;
        }
        let directory = oh.data_directories.get_debug_table()?;
        let optional = header.dos_header.pe_pointer as usize + SIZEOF_PE_MAGIC + SIZEOF_COFF_HEADER;
        let mut section_start = optional + usize::from(header.coff_header.size_of_optional_header);
        let sections = header
            .coff_header
            .sections(bytes, &mut section_start)
            .ok()?;
        let record_offset = sections.iter().find_map(|section| {
            let offset = directory
                .virtual_address
                .checked_sub(section.virtual_address)?;
            let end = offset.checked_add(28)?;
            section
                .pointer_to_raw_data
                .checked_add(offset)
                .filter(|_| end <= section.size_of_raw_data)
        })? as usize;
        let record = bytes.get(record_offset..record_offset.checked_add(28)?)?;
        let payload = LittleEndian::read_u32(&record[24..28]) as usize;
        let len = LittleEndian::read_u32(&record[16..20]) as usize;
        (directory.size >= 28
            && LittleEndian::read_u32(&record[12..16]) == 2 // CodeView
            && LittleEndian::read_u32(&record[20..24]) == 0 // external payload
            && len != 0
            && payload.checked_add(len).is_none_or(|end| end > bytes.len()))
        .then_some(optional + 96 + 6 * 8) // PE32 data directory 6
    }

    if let Some(directory) = stale_debug(bytes).filter(|&offset| offset + 8 <= bytes.len()) {
        let mut prepared = bytes.to_vec();
        prepared[directory..directory + 8].fill(0);
        std::borrow::Cow::Owned(prepared)
    } else {
        std::borrow::Cow::Borrowed(bytes)
    }
}

fn parse_wince_pe(bytes: &[u8]) -> Result<PE<'_>, LoadError> {
    let mut options = ParseOptions::default();
    options.parse_attribute_certificates = false;
    PE::parse_with_opts(bytes, &options).map_err(|e| LoadError::NotPe(e.to_string()))
}

/// Read the version resource without constructing or loading a guest image.
pub fn file_version_resource(bytes: &[u8]) -> Option<&[u8]> {
    file_resource(bytes, &ResourceKey::Id(16), &ResourceKey::Id(1))
        .ok()
        .flatten()
}

/// Read the four numeric file version components from VS_FIXEDFILEINFO.
pub fn file_fixed_version(bytes: &[u8]) -> Option<[u16; 4]> {
    let resource = file_version_resource(bytes)?;
    let length = usize::from(u16::from_le_bytes(resource.get(..2)?.try_into().ok()?));
    let value_length = u16::from_le_bytes(resource.get(2..4)?.try_into().ok()?);
    let key = "VS_VERSION_INFO"
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes);
    let key_end = 6 + key.clone().count();
    if value_length < 52 || !resource.get(6..key_end)?.iter().copied().eq(key) {
        return None;
    }
    let start = (key_end + 3) & !3;
    let fixed = resource.get(..length)?.get(start..start + 52)?;
    if fixed[..4] != 0xfeef_04bdu32.to_le_bytes() {
        return None;
    }
    let read = |offset| u16::from_le_bytes([fixed[offset], fixed[offset + 1]]);
    Some([read(10), read(8), read(14), read(12)])
}

/// A borrowed resource directory for repeated reads from one PE file.
pub struct FileResources<'a> {
    bytes: &'a [u8],
    sections: Vec<goblin::pe::section_table::SectionTable>,
    entries: Vec<ResourceEntry>,
}

impl<'a> FileResources<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, LoadError> {
        let parser_input = pe_parser_input(bytes);
        let pe = parse_wince_pe(&parser_input)?;
        let entries = resources::collect_resources(bytes, &pe)?;
        Ok(Self {
            bytes,
            sections: pe.sections,
            entries,
        })
    }

    pub fn names(&self, ty: ResourceKey) -> impl Iterator<Item = &ResourceKey> {
        self.entries
            .iter()
            .filter(move |entry| entry.ty == ty)
            .map(|entry| &entry.name)
    }

    pub fn get(&self, ty: &ResourceKey, name: &ResourceKey) -> Result<Option<&'a [u8]>, LoadError> {
        self.entries
            .iter()
            .find(|entry| entry.ty == *ty && entry.name == *name)
            .map(|entry| resource_bytes(self.bytes, &self.sections, entry))
            .transpose()
    }
}

/// Read a resource without constructing or loading a guest image.
pub fn file_resource<'a>(
    bytes: &'a [u8],
    ty: &ResourceKey,
    name: &ResourceKey,
) -> Result<Option<&'a [u8]>, LoadError> {
    FileResources::parse(bytes)?.get(ty, name)
}

/// Read all resources of a named type without constructing a guest image.
pub fn file_resources<'a>(
    bytes: &'a [u8],
    ty: &ResourceKey,
) -> Result<Vec<(ResourceKey, &'a [u8])>, LoadError> {
    let resources = FileResources::parse(bytes)?;
    resources
        .entries
        .iter()
        .filter(|entry| entry.ty == *ty)
        .map(|entry| {
            resource_bytes(bytes, &resources.sections, entry).map(|data| (entry.name.clone(), data))
        })
        .collect()
}

fn resource_bytes<'a>(
    bytes: &'a [u8],
    sections: &[goblin::pe::section_table::SectionTable],
    entry: &ResourceEntry,
) -> Result<&'a [u8], LoadError> {
    let invalid = || LoadError::SectionOob("resource outside file section".into());
    let section = sections
        .iter()
        .find(|section| {
            entry.data_rva >= section.virtual_address
                && entry.data_rva - section.virtual_address < section.size_of_raw_data
        })
        .ok_or_else(invalid)?;
    let offset = entry.data_rva - section.virtual_address;
    if entry.size > section.size_of_raw_data - offset {
        return Err(invalid());
    }
    let start = section
        .pointer_to_raw_data
        .checked_add(offset)
        .ok_or_else(invalid)? as usize;
    let end = start.checked_add(entry.size as usize).ok_or_else(invalid)?;
    bytes.get(start..end).ok_or_else(invalid)
}

/// Read launcher metadata without allocating a guest virtual image or its BSS.
#[derive(Debug)]
pub struct FileMetadata {
    /// Matches the loaded image without allocating its virtual sections.
    pub native_arm: bool,
    /// Only native Windows CE subsystem versions describe a CE target.
    pub ce_target: Option<(u16, u16)>,
    pub machine: u16,
    pub imports: Vec<ImportSymbol>,
    pub high_resolution_aware: bool,
    /// Same layout estimate as [LoadedImage::likely_wvga].
    pub likely_wvga: bool,
}

pub fn file_metadata(bytes: &[u8]) -> Result<FileMetadata, LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    let machine = architecture::effective_machine(bytes, &pe);
    if pe.is_64
        || !matches!(
            machine,
            machine::ARM
                | machine::THUMB
                | machine::ARMNT
                | machine::I386
                | machine::MIPS_R3000
                | machine::MIPS_R4000
        )
    {
        return Err(LoadError::UnsupportedMachine(machine));
    }
    let mut imports = collect_imports(bytes, &pe)?;
    // Catalogue only. The loader still binds the original PE import table.
    if let Some(extra) = upx_metadata::imports(bytes, &pe) {
        imports.extend(extra);
    }
    let high_resolution_aware = collect_resources(bytes, &pe)
        .unwrap_or_default()
        .iter()
        .any(|r| {
            if !is_resolution_flag(r) {
                return false;
            }
            pe.sections.iter().any(|section| {
                let Some(offset) = r.data_rva.checked_sub(section.virtual_address) else {
                    return false;
                };
                if u64::from(section.pointer_to_raw_data) + u64::from(section.size_of_raw_data)
                    > bytes.len() as u64
                {
                    return false;
                }
                // Match the loaded-image bounds, including truncated raw sections.
                if offset
                    .checked_add(2)
                    .is_none_or(|end| end > section.virtual_size.min(section.size_of_raw_data))
                {
                    return false;
                }
                let Some(start) = section.pointer_to_raw_data.checked_add(offset) else {
                    return false;
                };
                bytes.get(start as usize..(start as usize).saturating_add(2)) == Some(&[1, 0][..])
            })
        });
    let ce_target = pe.header.optional_header.as_ref().and_then(|header| {
        let w = &header.windows_fields;
        (w.subsystem == subsystem::WINDOWS_CE_GUI
            && w.major_subsystem_version != 0
            && header.data_directories.get_clr_runtime_header().is_none())
        .then_some((w.major_subsystem_version, w.minor_subsystem_version))
    });
    let managed = clr_runtime_version(bytes, &pe).is_some();
    let likely_wvga = pe.header.optional_header.as_ref().is_some_and(|header| {
        panel::likely_wvga(
            machine,
            header.windows_fields.subsystem,
            header.standard_fields.address_of_entry_point as u32,
            managed,
            pe.sections
                .iter()
                .filter(|s| s.characteristics & 0x2000_0000 != 0)
                .filter_map(|s| {
                    let start = s.pointer_to_raw_data as usize;
                    let raw = bytes.get(start..start.checked_add(s.size_of_raw_data as usize)?)?;
                    Some((
                        s.virtual_address,
                        &raw[..raw.len().min(s.virtual_size as usize)],
                    ))
                }),
        )
    });
    Ok(FileMetadata {
        likely_wvga,
        native_arm: native_arm(machine, managed),
        ce_target,
        machine,
        imports,
        high_resolution_aware,
    })
}

/// Parse and lay out a PE32 image from raw bytes.
pub fn load_bytes(bytes: &[u8]) -> Result<LoadedImage, LoadError> {
    load_bytes_inner(bytes, None)
}

/// Load a PE for optional analysis with a cap on the total mapped section bytes.
pub fn load_bytes_bounded(bytes: &[u8], max_section_bytes: u64) -> Result<LoadedImage, LoadError> {
    load_bytes_inner(bytes, Some(max_section_bytes))
}

fn load_bytes_inner(
    bytes: &[u8],
    max_section_bytes: Option<u64>,
) -> Result<LoadedImage, LoadError> {
    // Exact Gizmondo envelope recognition is independent of archive/source.
    // Decode only the loading copy; installed files and VHDs stay untouched.
    let mut decoded;
    let bytes = if gizmondo::is_encrypted(bytes) {
        if bytes.len() > 256 * 1024 * 1024 {
            return Err(LoadError::NotPe(
                "Encrypted Gizmondo image exceeds size limit".into(),
            ));
        }
        decoded = bytes.to_vec();
        gizmondo::decode(&mut decoded)?;
        log::info!("decoded encrypted Gizmondo executable in memory");
        decoded.as_slice()
    } else {
        bytes
    };
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    if pe.is_64 {
        return Err(LoadError::UnsupportedMachine(pe.header.coff_header.machine));
    }
    let machine = architecture::effective_machine(bytes, &pe);
    if machine != pe.header.coff_header.machine {
        log::info!("recovered CE execution machine {machine:#06x} from packed function metadata (COFF declares {:#06x})", pe.header.coff_header.machine);
    }
    let oh = pe
        .header
        .optional_header
        .ok_or_else(|| LoadError::NotPe("missing optional header".into()))?;

    let image_base = oh.windows_fields.image_base as u32;
    let size_of_image = oh.windows_fields.size_of_image;
    let entry_point = oh.standard_fields.address_of_entry_point as u32;
    let subsys = oh.windows_fields.subsystem;
    let managed_runtime = clr_runtime_version(bytes, &pe);

    if !matches!(
        machine,
        machine::ARM
            | machine::THUMB
            | machine::ARMNT
            | machine::I386
            | machine::MIPS_R3000
            | machine::MIPS_R4000
    ) {
        return Err(LoadError::UnsupportedMachine(machine));
    }
    // Don't reject other subsystems — the user may want to inspect a
    // desktop image (the JumpyBall zip is x86 GUI for example).

    if max_section_bytes.is_some_and(|limit| {
        pe.sections
            .iter()
            .map(|s| u64::from(s.virtual_size))
            .sum::<u64>()
            > limit
    }) {
        return Err(LoadError::SectionOob(
            "mapped sections exceed analysis limit".into(),
        ));
    }
    let mut sections = Vec::with_capacity(pe.sections.len());
    for s in &pe.sections {
        let name = String::from_utf8_lossy(&s.name)
            .trim_end_matches('\0')
            .to_string();
        let va = s.virtual_address;
        let vs = s.virtual_size;
        let raw_off = s.pointer_to_raw_data as usize;
        let raw_size = s.size_of_raw_data as usize;
        let mut data = Vec::with_capacity(vs as usize);
        if raw_off + raw_size <= bytes.len() && raw_size > 0 {
            data.extend_from_slice(&bytes[raw_off..raw_off + raw_size.min(vs as usize)]);
        }
        // Pad up to virtual size with zeroes (BSS).
        if data.len() < vs as usize {
            data.resize(vs as usize, 0);
        }
        // Repair only the complete ARM packed-file EOF routine accidentally
        // matched by the eight-byte SDP_Init patch in GizmondoCrackingTool.
        // Work on the loaded copy; the user's executable remains unchanged.
        if matches!(machine, machine::ARM | machine::THUMB | machine::ARMNT)
            && s.characteristics & 0x2000_0000 != 0
        {
            let camera_repaired = repair_arm_camera_preview(&mut data, va);
            if camera_repaired != 0 {
                log::debug!(
                    "enabled continuous camera preview in the matched Catapult ARM routine"
                );
            }
            let repaired = repair_patched_arm_packed_eof(&mut data, va);
            if repaired != 0 {
                log::info!("restored {repaired} packed-file EOF comparison(s) in section {name}");
            }
        }
        sections.push(LoadedSection {
            name,
            virtual_address: va,
            virtual_size: vs,
            characteristics: s.characteristics,
            data,
        });
    }

    let imports = collect_imports(bytes, &pe)?;
    let exports = collect_exports(&pe);
    let resources = collect_resources(bytes, &pe).unwrap_or_default();

    let mut image = LoadedImage {
        source_path: String::new(),
        machine,
        subsystem: subsys,
        subsystem_version: (
            oh.windows_fields.major_subsystem_version,
            oh.windows_fields.minor_subsystem_version,
        ),
        ce_entry_thumb: None,
        image_base,
        size_of_image,
        stack_reserve: oh.windows_fields.size_of_stack_reserve as u32,
        entry_point,
        sections,
        imports,
        exports,
        resources,
        managed_runtime,
    };
    image.ce_entry_thumb = image.ce_pdata_entry_uses_thumb();
    Ok(image)
}

/// A PE export redirected to another DLL's name or ordinal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportForwarder {
    pub dll: String,
    pub binding: ImportBinding,
}

/// Prepare a native runtime DLL at a new base. Forwarders are omitted from
/// direct addresses; the dependency loader resolves `export_forwarders` before
/// executing any guest code. A forwarder string is never an executable export.
pub fn prepare_runtime_module(
    image: &mut LoadedImage,
    bytes: &[u8],
    base: u32,
) -> Result<(), LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    let oh = pe
        .header
        .optional_header
        .ok_or_else(|| LoadError::NotPe("missing optional header".into()))?;
    if let Some(dir) = oh.data_directories.get_export_table() {
        image.exports = read_image_exports(
            image,
            dir.virtual_address,
            dir.size,
            ExportUsage::RuntimeBinding,
        )?
        .0;
    }
    let delta = base.wrapping_sub(image.image_base);
    if delta != 0 {
        let dir = oh
            .data_directories
            .get_base_relocation_table()
            .filter(|d| d.size != 0)
            .ok_or_else(|| LoadError::NotPe("runtime DLL has no base relocations".into()))?;
        let relocations = image_rva_bytes(image, dir.virtual_address, dir.size)?.to_vec();
        apply_runtime_relocations(image, &relocations, delta)?;
    }
    for import in &mut image.imports {
        import.iat_va = base.wrapping_add(import.iat_va.wrapping_sub(image.image_base));
    }
    if delta == 0
        && oh
            .data_directories
            .get_base_relocation_table()
            .is_none_or(|directory| directory.virtual_address == 0 || directory.size == 0)
    {
        cerom::apply_fixed_sections(image)?;
    }
    image.image_base = base;
    Ok(())
}

/// Fixed ROM DLLs run at their preferred address. Some extractions retain a
/// relocation directory pointing just beyond the image that the ROM mapped.
pub fn runtime_module_has_relocations(
    image: &LoadedImage,
    bytes: &[u8],
) -> Result<bool, LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    let oh = pe
        .header
        .optional_header
        .ok_or_else(|| LoadError::NotPe("missing optional header".into()))?;
    let Some(directory) = oh
        .data_directories
        .get_base_relocation_table()
        .filter(|directory| directory.virtual_address != 0 && directory.size != 0)
    else {
        return Ok(false);
    };
    let dll = goblin::pe::characteristic::is_dll(pe.header.coff_header.characteristics);
    Ok(!dll || !is_split_rom_relocation_tail(image, directory.virtual_address, directory.size))
}

fn is_split_rom_relocation_tail(image: &LoadedImage, rva: u32, size: u32) -> bool {
    // A wrapped writable section independently identifies a split ROM
    // layout. Reject ordinary or partially mapped relocation directories.
    let Some(end) = rva.checked_add(size) else {
        return false;
    };
    rva == image.size_of_image
        && !image.sections.iter().any(|section| {
            section.virtual_address < end
                && section
                    .virtual_address
                    .saturating_add(section.virtual_size.max(section.data.len() as u32))
                    > rva
        })
        && image.sections.iter().any(|section| {
            section.virtual_size != 0
                && section.is_writable()
                && !section.is_executable()
                && image
                    .image_base
                    .checked_add(section.virtual_address)
                    .is_none()
        })
        && image.section_mappings_at(image.image_base, true).is_ok()
}

/// Read forwarder metadata without mapping or executing the supplied DLL.
pub fn export_forwarders(
    image: &LoadedImage,
    bytes: &[u8],
) -> Result<BTreeMap<String, ExportForwarder>, LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    match pe
        .header
        .optional_header
        .as_ref()
        .and_then(|oh| oh.data_directories.get_export_table())
    {
        Some(dir) => Ok(read_image_exports(
            image,
            dir.virtual_address,
            dir.size,
            ExportUsage::RuntimeBinding,
        )?
        .1),
        None => Ok(BTreeMap::new()),
    }
}

fn image_ascii(image: &LoadedImage, rva: u32, limit: u32) -> Result<String, LoadError> {
    let mut name = Vec::new();
    for offset in 0..limit.min(4096) {
        let at = rva
            .checked_add(offset)
            .ok_or_else(|| LoadError::NotPe("export string overflow".into()))?;
        let byte = image_rva_bytes(image, at, 1)?[0];
        if byte == 0 {
            if name.is_empty() {
                return Err(LoadError::NotPe("empty export string".into()));
            }
            return String::from_utf8(name)
                .map_err(|_| LoadError::NotPe("invalid export string".into()));
        }
        if !byte.is_ascii() {
            return Err(LoadError::NotPe("non-ASCII export string".into()));
        }
        name.push(byte);
    }
    Err(LoadError::NotPe("unterminated export string".into()))
}

fn parse_forwarder(text: &str) -> Result<ExportForwarder, LoadError> {
    let invalid = || LoadError::NotPe(format!("invalid export forwarder {text:?}"));
    let (dll, symbol) = text.rsplit_once('.').ok_or_else(invalid)?;
    if dll.is_empty()
        || dll == "."
        || dll == ".."
        || dll.contains(['\\', '/', ':'])
        || symbol.is_empty()
    {
        return Err(invalid());
    }
    let binding = if let Some(ordinal) = symbol.strip_prefix('#') {
        if ordinal.is_empty() || !ordinal.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        ImportBinding::Ordinal(ordinal.parse().map_err(|_| invalid())?)
    } else {
        ImportBinding::Name(symbol.into())
    };
    Ok(ExportForwarder {
        dll: normalize_import_dll(dll).to_ascii_lowercase(),
        binding,
    })
}

type RuntimeExports = (IndexMap<String, u32>, BTreeMap<String, ExportForwarder>);

#[derive(Clone, Copy)]
enum ExportUsage {
    RuntimeBinding,
    OrdinalMetadata,
}

fn read_image_exports(
    image: &LoadedImage,
    directory: u32,
    size: u32,
    usage: ExportUsage,
) -> Result<RuntimeExports, LoadError> {
    let end = directory
        .checked_add(size)
        .filter(|_| size >= 40)
        .ok_or_else(|| LoadError::NotPe("invalid export directory size".into()))?;
    let table = image_rva_bytes(image, directory, 40)?;
    let base = LittleEndian::read_u32(&table[16..20]);
    let count = LittleEndian::read_u32(&table[20..24]);
    let names_count = LittleEndian::read_u32(&table[24..28]);
    if count > 65536 || names_count > 65536 {
        return Err(LoadError::NotPe("CE export quota exceeded".into()));
    }
    if count == 0 && names_count == 0 {
        return Ok((IndexMap::new(), BTreeMap::new()));
    }
    let addresses = image_rva_bytes(
        image,
        LittleEndian::read_u32(&table[28..32]),
        count
            .checked_mul(4)
            .ok_or_else(|| LoadError::NotPe("export address count overflow".into()))?,
    )?;
    let mut direct = IndexMap::new();
    let mut forwarded = BTreeMap::new();
    for (index, entry) in addresses.chunks_exact(4).enumerate() {
        let rva = LittleEndian::read_u32(entry);
        if rva == 0 {
            continue;
        }
        let ordinal = base
            .checked_add(index as u32)
            .filter(|n| *n <= u16::MAX as u32)
            .ok_or_else(|| LoadError::NotPe("export ordinal exceeds CE ABI".into()))?;
        let key = format!("#{ordinal}");
        if rva >= directory && rva < end {
            forwarded.insert(key, parse_forwarder(&image_ascii(image, rva, end - rva)?)?);
        } else {
            // Metadata import needs names/ordinals, not callable addresses.
            // Reconstructed CE4 coredll data exports can retain RVAs in the
            // original image's reserved data range after the RAM section was
            // rebased. Do not execute or repair those addresses. Native DLL
            // binding still requires an actual mapped target; metadata-only
            // reads accept reserved image RVAs while keeping all table, name,
            // index and forwarder validation shared with the runtime path.
            if matches!(usage, ExportUsage::RuntimeBinding) || rva >= image.size_of_image {
                image_rva_bytes(image, rva & !1, 1)?;
            }
            direct.insert(key, rva);
        }
    }
    if names_count != 0 {
        let names = image_rva_bytes(
            image,
            LittleEndian::read_u32(&table[32..36]),
            names_count
                .checked_mul(4)
                .ok_or_else(|| LoadError::NotPe("export name count overflow".into()))?,
        )?;
        let indices = image_rva_bytes(
            image,
            LittleEndian::read_u32(&table[36..40]),
            names_count
                .checked_mul(2)
                .ok_or_else(|| LoadError::NotPe("export ordinal count overflow".into()))?,
        )?;
        for (pointer, index) in names.chunks_exact(4).zip(indices.chunks_exact(2)) {
            let index = u32::from(LittleEndian::read_u16(index));
            if index >= count {
                return Err(LoadError::NotPe("export name index out of range".into()));
            }
            let name = image_ascii(image, LittleEndian::read_u32(pointer), 4096)?;
            if direct.contains_key(&name) || forwarded.contains_key(&name) {
                return Err(LoadError::NotPe("duplicate export name".into()));
            }
            let key = format!(
                "#{}",
                base.checked_add(index)
                    .ok_or_else(|| LoadError::NotPe("export ordinal overflow".into()))?
            );
            if let Some(rva) = direct.get(&key).copied() {
                direct.insert(name, rva);
            } else if let Some(target) = forwarded.get(&key).cloned() {
                forwarded.insert(name, target);
            } else {
                return Err(LoadError::NotPe("named export has no address".into()));
            }
        }
    }
    Ok((direct, forwarded))
}

fn image_rva_bytes(image: &LoadedImage, rva: u32, size: u32) -> Result<&[u8], LoadError> {
    for section in &image.sections {
        if let Some(offset) = rva.checked_sub(section.virtual_address) {
            let end = (offset as usize)
                .checked_add(size as usize)
                .ok_or_else(|| LoadError::SectionOob("RVA overflow".into()))?;
            if let Some(bytes) = section.data.get(offset as usize..end) {
                return Ok(bytes);
            }
        }
    }
    Err(LoadError::SectionOob(format!("RVA 0x{rva:x}, size {size}")))
}

/// Exact named ordinals from a local CE DLL, without loading its code.
/// System images use this metadata to select HLE handlers at the IAT boundary.
pub fn export_ordinals(bytes: &[u8]) -> Result<std::collections::HashMap<u16, String>, LoadError> {
    let parser_input = pe_parser_input(bytes);
    let pe = parse_wince_pe(&parser_input)?;
    let image = load_bytes(bytes)?;
    let Some(dir) = pe
        .header
        .optional_header
        .as_ref()
        .and_then(|oh| oh.data_directories.get_export_table())
    else {
        return Ok(std::collections::HashMap::new());
    };
    // Validate the same table used by runtime linking, without binding or
    // dereferencing the exported code/data. System API providers use only the
    // exact name-to-ordinal relation from this read-only metadata operation.
    read_image_exports(
        &image,
        dir.virtual_address,
        dir.size,
        ExportUsage::OrdinalMetadata,
    )?;
    let table = image_rva_bytes(&image, dir.virtual_address, 40)?;
    let base = LittleEndian::read_u32(&table[16..20]);
    let count = LittleEndian::read_u32(&table[24..28]);
    let pointers = image_rva_bytes(
        &image,
        LittleEndian::read_u32(&table[32..36]),
        count
            .checked_mul(4)
            .ok_or_else(|| LoadError::NotPe("export count overflow".into()))?,
    )?;
    let indices = image_rva_bytes(
        &image,
        LittleEndian::read_u32(&table[36..40]),
        count
            .checked_mul(2)
            .ok_or_else(|| LoadError::NotPe("export count overflow".into()))?,
    )?;
    let mut result = std::collections::HashMap::new();
    for (pointer, index) in pointers.chunks_exact(4).zip(indices.chunks_exact(2)) {
        let ordinal = (base + u32::from(LittleEndian::read_u16(index))) as u16;
        let name = image_ascii(&image, LittleEndian::read_u32(pointer), 4096)?;
        // Multiple names may alias an ordinal. Keep the first PE name deterministically.
        result.entry(ordinal).or_insert(name);
    }
    Ok(result)
}

fn apply_runtime_relocations(
    image: &mut LoadedImage,
    data: &[u8],
    delta: u32,
) -> Result<(), LoadError> {
    let mut cursor = 0usize;
    while cursor < data.len() {
        let header = data
            .get(cursor..cursor + 8)
            .ok_or_else(|| LoadError::NotPe("truncated relocation block".into()))?;
        let page = LittleEndian::read_u32(&header[..4]);
        let size = LittleEndian::read_u32(&header[4..]) as usize;
        if size < 8 || !size.is_multiple_of(2) || size > data.len() - cursor {
            return Err(LoadError::NotPe("invalid relocation block size".into()));
        }
        for entry in data[cursor + 8..cursor + size].chunks_exact(2) {
            let entry = LittleEndian::read_u16(entry);
            let kind = entry >> 12;
            if kind == 0 {
                continue;
            } // IMAGE_REL_BASED_ABSOLUTE padding
            if kind != 3 {
                return Err(LoadError::NotPe(format!(
                    "unsupported runtime relocation {kind}"
                )));
            }
            let rva = page
                .checked_add(u32::from(entry & 0xfff))
                .ok_or_else(|| LoadError::NotPe("relocation RVA overflow".into()))?;
            let value = LittleEndian::read_u32(image_rva_bytes(image, rva, 4)?).wrapping_add(delta);
            let section = image
                .sections
                .iter_mut()
                .find(|s| {
                    rva >= s.virtual_address
                        && (rva - s.virtual_address) as usize <= s.data.len().saturating_sub(4)
                })
                .ok_or_else(|| LoadError::SectionOob("relocation target".into()))?;
            let offset = (rva - section.virtual_address) as usize;
            LittleEndian::write_u32(&mut section.data[offset..offset + 4], value);
        }
        cursor += size;
    }
    Ok(())
}

fn clr_runtime_version(bytes: &[u8], pe: &PE<'_>) -> Option<String> {
    let optional_header = pe.header.optional_header?;
    let dir = optional_header.data_directories.get_clr_runtime_header()?;
    if dir.virtual_address == 0 || dir.size < 16 {
        return None;
    }
    let section = pe.sections.iter().find(|s| {
        let start = s.virtual_address;
        let end = start.saturating_add(s.virtual_size.max(s.size_of_raw_data));
        dir.virtual_address >= start && dir.virtual_address.saturating_add(16) <= end
    })?;
    let clr_offset = section
        .pointer_to_raw_data
        .checked_add(dir.virtual_address.checked_sub(section.virtual_address)?)?
        as usize;
    let clr_end = clr_offset.checked_add(dir.size as usize)?;
    if clr_end > bytes.len() {
        return None;
    }
    let metadata_rva = u32::from_le_bytes(bytes[clr_offset + 8..clr_offset + 12].try_into().ok()?);
    let metadata_size =
        u32::from_le_bytes(bytes[clr_offset + 12..clr_offset + 16].try_into().ok()?);
    let metadata_section = pe.sections.iter().find(|s| {
        let start = s.virtual_address;
        let end = start.saturating_add(s.virtual_size.max(s.size_of_raw_data));
        metadata_rva >= start && metadata_rva < end
    })?;
    let metadata_offset = metadata_section
        .pointer_to_raw_data
        .checked_add(metadata_rva.checked_sub(metadata_section.virtual_address)?)?
        as usize;
    let metadata_end = metadata_offset.checked_add(metadata_size as usize)?;
    if metadata_end > bytes.len() || metadata_size < 16 {
        return Some("unknown CLR runtime".to_string());
    }
    if bytes.get(metadata_offset..metadata_offset + 4) != Some(b"BSJB") {
        return Some("unknown CLR runtime".to_string());
    }
    let version_len = u32::from_le_bytes(
        bytes[metadata_offset + 12..metadata_offset + 16]
            .try_into()
            .ok()?,
    ) as usize;
    let version_start = metadata_offset + 16;
    let version_end = version_start.checked_add(version_len)?.min(metadata_end);
    let version = bytes.get(version_start..version_end)?;
    let nul = version
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(version.len());
    let text = String::from_utf8_lossy(&version[..nul]).trim().to_string();
    Some(if text.is_empty() {
        "unknown CLR runtime".to_string()
    } else {
        text
    })
}

fn collect_exports(pe: &PE) -> IndexMap<String, u32> {
    let mut out = IndexMap::new();
    let has_export_table = pe
        .header
        .optional_header
        .map(|h| h.data_directories.get_export_table().is_some())
        .unwrap_or(false);
    if has_export_table {
        for e in &pe.exports {
            if let Some(name) = e.name {
                out.insert(name.to_string(), e.rva as u32);
            }
        }
    }
    out
}

/// Normalize a DLL name taken from the import directory.
///
/// MSVC writes `COREDLL.dll`, but CeGCC / mingw32ce writes the bare
/// module name with no extension (`COREDLL`). Everything downstream —
/// the dispatcher's `(dll, name)` handler keys, the native ARM thunk
/// table, the constant-return thunks and the dynamic-export list — keys
/// on the lower-cased name *with* the `.dll` suffix, so a suffix-less
/// name misses all of them and every import silently degrades to an
/// unimplemented stub. Appending the extension here, at the single point
/// the name enters the loader, keeps that assumption true for both
/// toolchains.
///
/// A name that already carries an extension is left alone: WinCE modules
/// are referenced by file name and `.dll` is not the only one in use
/// (`.cpl`, `.drv`).
fn normalize_import_dll(name: &str) -> String {
    if name.is_empty() || name.contains('.') {
        return name.to_string();
    }
    format!("{name}.dll")
}

fn collect_imports(bytes: &[u8], pe: &PE) -> Result<Vec<ImportSymbol>, LoadError> {
    let mut out = Vec::new();
    let oh = pe
        .header
        .optional_header
        .ok_or_else(|| LoadError::BadImports("no optional header".into()))?;
    let dir = match oh.data_directories.get_import_table() {
        Some(d) if d.size > 0 => d,
        _ => return Ok(out),
    };

    let img_base = oh.windows_fields.image_base as u32;
    let read_va = |va: u32| -> Option<&[u8]> {
        // Find the section that contains `va` and slice from it.
        for s in &pe.sections {
            let start = s.virtual_address;
            let end = start.saturating_add(s.virtual_size.max(s.size_of_raw_data));
            if va >= start && va < end {
                let off = (va - start) as usize + s.pointer_to_raw_data as usize;
                if off < bytes.len() {
                    return Some(&bytes[off..]);
                }
            }
        }
        None
    };
    let read_cstring = |va: u32| -> Option<String> {
        let slice = read_va(va)?;
        let len = slice.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&slice[..len])
            .ok()
            .map(|s| s.to_string())
    };

    // The import directory RVA is relative to the image base.
    let dir_rva = dir.virtual_address;
    let mut idx = dir_rva;
    loop {
        let descriptor =
            read_va(idx).ok_or_else(|| LoadError::BadImports("descriptor oob".into()))?;
        if descriptor.len() < 20 {
            break;
        }
        let original_first_thunk = LittleEndian::read_u32(&descriptor[0..4]);
        let _timestamp = LittleEndian::read_u32(&descriptor[4..8]);
        let _forwarder = LittleEndian::read_u32(&descriptor[8..12]);
        let name_rva = LittleEndian::read_u32(&descriptor[12..16]);
        let first_thunk = LittleEndian::read_u32(&descriptor[16..20]);
        if original_first_thunk == 0 && name_rva == 0 && first_thunk == 0 {
            break;
        }
        let dll_name = normalize_import_dll(&read_cstring(name_rva).unwrap_or_default());
        // Walk the lookup table — prefer OriginalFirstThunk, fall back to
        // FirstThunk if the linker omitted the lookup table.
        let lookup_rva = if original_first_thunk != 0 {
            original_first_thunk
        } else {
            first_thunk
        };
        let mut t = lookup_rva;
        let mut iat = first_thunk;
        loop {
            let entry_slice = match read_va(t) {
                Some(s) if s.len() >= 4 => s,
                _ => break,
            };
            let entry = LittleEndian::read_u32(&entry_slice[..4]);
            if entry == 0 {
                break;
            }
            let binding = if entry & 0x8000_0000 != 0 {
                ImportBinding::Ordinal((entry & 0xFFFF) as u16)
            } else {
                let hint_name_va = entry & 0x7FFF_FFFF;
                // Skip the 2-byte hint, then a NUL-terminated ASCII name.
                let s = read_va(hint_name_va)
                    .ok_or_else(|| LoadError::BadImports("hint oob".into()))?;
                if s.len() < 3 {
                    return Err(LoadError::BadImports("short hint".into()));
                }
                let name_bytes = &s[2..];
                let len = name_bytes
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_bytes.len());
                let name = std::str::from_utf8(&name_bytes[..len])
                    .map_err(|_| LoadError::BadImports("non-utf8 import name".into()))?
                    .to_string();
                ImportBinding::Name(name)
            };
            out.push(ImportSymbol {
                dll: dll_name.clone(),
                binding,
                iat_va: img_base.wrapping_add(iat),
            });
            t += 4;
            iat += 4;
        }
        idx += 20;
    }
    Ok(out)
}

mod packed_eof;
use packed_eof::repair_patched_arm_packed_eof;

// Catapult's recognized ARM routine invalidates a new preview when tracking
// returns zero markers. Keep the acquired-frame flag for the render path,
// while the tracking count, transforms and retry timing remain guest-owned.
// Match the entire routine suffix, never a filename or short opcode pair;
// patch only the loaded copy, leaving the executable on disk untouched.
const ARM_CAMERA_PREVIEW_GATE: [u32; 48] = [
    0xe3500000, 0x0a0000df, 0xe3a04c23, 0xe3a00001, 0xe3844010, 0xe7cb0004, 0xe28b0c22, 0xe59020fc,
    0xe28b1c23, 0xe1a00002, 0xe5922000, 0xe5923008, 0xe1a0e00f, 0xe12fff13, 0xe28b3c22, 0xe59310fc,
    0xe1a00001, 0xe5911000, 0xe5912010, 0xe1a0e00f, 0xe12fff12, 0xe3500000, 0x1a000018, 0xe3a00000,
    0xe7cb0004, 0xe28b1c22, 0xe59f4324, 0xe28b0c22, 0xe59000f0, 0xe3a02002, 0xe59110f4, 0xe3a03000,
    0xe5944000, 0xe1a0e00f, 0xe12fff14, 0xe28b3c22, 0xe59340e8, 0xe28b2c22, 0xe59230ec, 0xe0542000,
    0xe0c33001, 0xe28b0c22, 0xe28b1c22, 0xe58020e8, 0xe58130ec, 0xe28dd094, 0xe8bd4ff0, 0xe12fff1e,
];

fn repair_arm_camera_preview(data: &mut [u8], section_rva: u32) -> usize {
    let signature: Vec<u8> = ARM_CAMERA_PREVIEW_GATE
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    let first = ((4 - (section_rva & 3)) & 3) as usize;
    let mut repaired = 0;
    for offset in (first..data.len()).step_by(4) {
        if data.get(offset..offset + signature.len()) == Some(signature.as_slice()) {
            // STRB r0,[r11,r4], with r0 == 0 on the zero-marker path.
            data[offset + 96..offset + 100].copy_from_slice(&0xe1a0_0000u32.to_le_bytes());
            repaired += 1;
        }
    }
    repaired
}

/// Group imports by DLL name (lower-cased) for nicer reporting.
pub fn imports_by_dll(image: &LoadedImage) -> BTreeMap<String, Vec<&ImportSymbol>> {
    let mut by_dll: BTreeMap<String, Vec<&ImportSymbol>> = BTreeMap::new();
    for imp in &image.imports {
        by_dll
            .entry(imp.dll.to_ascii_lowercase())
            .or_default()
            .push(imp);
    }
    by_dll
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_preview_repair_keeps_the_frame_when_tracking_finds_no_marker() {
        let original: Vec<u8> = ARM_CAMERA_PREVIEW_GATE
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        let mut loaded = original.clone();
        assert_eq!(repair_arm_camera_preview(&mut loaded, 0x1000), 1);
        let mut expected = original.clone();
        expected[96..100].copy_from_slice(&0xe1a0_0000u32.to_le_bytes());
        assert_eq!(loaded, expected); // Only the preview flag store changes.
        assert_eq!(repair_arm_camera_preview(&mut loaded, 0x1000), 0);
        for index in 0..ARM_CAMERA_PREVIEW_GATE.len() {
            let mut unrelated = original.clone();
            unrelated[index * 4] ^= 1;
            let before = unrelated.clone();
            assert_eq!(repair_arm_camera_preview(&mut unrelated, 0x1000), 0);
            assert_eq!(unrelated, before);
        }
        assert_eq!(
            repair_arm_camera_preview(&mut original[..original.len() - 1].to_vec(), 0x1000),
            0
        );
        assert_eq!(repair_arm_camera_preview(&mut original.clone(), 0x1001), 0);
    }

    #[test]
    fn runtime_relocations_adjust_highlow_and_reject_invalid_blocks() {
        let mut image = LoadedImage {
            source_path: String::new(),
            machine: machine::ARM,
            subsystem: subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            ce_entry_thumb: None,
            image_base: 0x100000,
            stack_reserve: 0x10000,
            size_of_image: 0x2000,
            entry_point: 0,
            imports: vec![],
            exports: IndexMap::new(),
            resources: vec![],
            managed_runtime: None,
            sections: vec![LoadedSection {
                name: ".data".into(),
                virtual_address: 0x1000,
                virtual_size: 8,
                characteristics: 0,
                data: 0x101234u32.to_le_bytes().repeat(2),
            }],
        };
        let mut block = Vec::new();
        block.extend_from_slice(&0x1000u32.to_le_bytes());
        block.extend_from_slice(&12u32.to_le_bytes());
        block.extend_from_slice(&0x3000u16.to_le_bytes());
        block.extend_from_slice(&0u16.to_le_bytes());
        apply_runtime_relocations(&mut image, &block, 0x2ff00000).unwrap();
        assert_eq!(
            LittleEndian::read_u32(&image.sections[0].data[..4]),
            0x30001234
        );
        assert_eq!(
            LittleEndian::read_u32(&image.sections[0].data[4..]),
            0x101234
        );
        block[8..10].copy_from_slice(&0x7000u16.to_le_bytes());
        assert!(apply_runtime_relocations(&mut image, &block, 1).is_err());
        assert!(apply_runtime_relocations(&mut image, &block[..9], 1).is_err());
        block[8..10].copy_from_slice(&0x3006u16.to_le_bytes());
        assert!(apply_runtime_relocations(&mut image, &block, 1).is_err());
    }

    /// CeGCC / mingw32ce writes the bare module name into the import
    /// directory. Every consumer downstream keys on the name *with* the
    /// `.dll` suffix, so the loader has to supply it.
    #[test]
    fn suffixless_import_names_gain_the_dll_extension() {
        assert_eq!(normalize_import_dll("COREDLL"), "COREDLL.dll");
        assert_eq!(normalize_import_dll("aygshell"), "aygshell.dll");
    }

    /// MSVC already writes the extension, and the comparisons downstream
    /// are case-blind, so the name has to survive untouched.
    #[test]
    fn names_that_already_have_an_extension_are_left_alone() {
        for name in [
            "COREDLL.dll",
            "coredll.dll",
            "libGLES_CM.dll",
            // Not every WinCE module is a `.dll`.
            "keybd.drv",
            "ctlpnl.cpl",
            // A versioned name keeps its dots too.
            "fmodce370.dll",
        ] {
            assert_eq!(normalize_import_dll(name), name);
        }
    }

    /// A malformed import descriptor leaves `read_cstring` returning
    /// `None`, which becomes an empty name. Appending `.dll` there would
    /// invent a module called `.dll`.
    #[test]
    fn an_empty_name_stays_empty() {
        assert_eq!(normalize_import_dll(""), "");
    }

    pub(super) fn arm_image() -> LoadedImage {
        LoadedImage {
            source_path: "x".into(),
            machine: machine::ARM,
            subsystem: subsystem::WINDOWS_CE_GUI,
            subsystem_version: (4, 0),
            ce_entry_thumb: None,
            image_base: 0x10000,
            stack_reserve: 0x10000,
            size_of_image: 0,
            entry_point: 0,
            sections: vec![],
            imports: vec![],
            exports: IndexMap::new(),
            resources: vec![],
            managed_runtime: None,
        }
    }

    #[test]
    fn windows_gui_requires_valid_legacy_arm_pdata() {
        let mut img = arm_image();
        img.machine = machine::THUMB;
        img.subsystem = subsystem::WINDOWS_GUI;
        img.size_of_image = 0x3000;
        img.entry_point = 0x1000;
        img.sections.push(LoadedSection {
            name: ".pdata".into(),
            virtual_address: 0x2000,
            virtual_size: 24,
            characteristics: 0,
            data: [0x11000u32, 0xc0000401, 0x11011, 0x400, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect(),
        });
        assert_eq!(img.ce_function_table(0x20000), Some((0x22000, 16)));
        assert_eq!(img.ce_pdata_entry_uses_thumb(), Some(false));
        img.entry_point = 0x1011;
        assert_eq!(img.ce_pdata_entry_uses_thumb(), Some(true));
        img.machine = machine::ARMNT;
        assert_eq!(img.ce_function_table(img.image_base), None);
        img.machine = machine::THUMB;
        for start in [0x11008u32, 0x12ffe, 0xffff_fffc, 0x1000] {
            img.sections[0].data[8..12].copy_from_slice(&start.to_le_bytes());
            assert_eq!(img.ce_function_table(img.image_base), None);
            assert_eq!(img.ce_pdata_entry_uses_thumb(), None);
        }
    }

    #[test]
    fn machine_names() {
        let img = arm_image();
        assert_eq!(img.machine_name(), "ARM (legacy)");
        assert_eq!(img.entry_va(), 0x10000);
    }
}
