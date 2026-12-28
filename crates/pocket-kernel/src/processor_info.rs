//! WinCE IOCTL_PROCESSOR_INFORMATION. The physical architecture always
//! comes from the running backend, independently of descriptive OEM data.
pub use pocket_profiles::cpu::Identity;

pub fn encode(profile: &Identity, arch: pocket_cpu::Arch) -> [u8; 576] {
    fn string(field: &mut [u8], text: &str) {
        // Profile validation reserves space for the trailing zero.
        for (dst, unit) in field.chunks_exact_mut(2).zip(text.encode_utf16()) {
            dst.copy_from_slice(&unit.to_le_bytes());
        }
    }

    let mut data = [0u8; 576];
    data[..2].copy_from_slice(&1u16.to_le_bytes());
    if arch == pocket_cpu::Arch::Mips {
        string(&mut data[2..82], "MIPS");
        string(&mut data[84..164], "MIPS");
    } else {
        string(&mut data[2..82], &profile.core);
        data[82..84].copy_from_slice(&profile.revision.to_le_bytes());
        string(&mut data[84..164], &profile.name);
        data[164..166].copy_from_slice(&profile.silicon_revision.to_le_bytes());
        string(&mut data[166..366], &profile.catalog);
        string(&mut data[366..566], &profile.vendor);
    }
    // A name or calibration alone cannot advertise ISA flags or an OEM clock.
    data
}
