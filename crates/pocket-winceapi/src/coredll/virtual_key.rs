//! US keyboard, set 1. The high byte holds the E0/E1 prefix for extended keys.
//! Keep MapVirtualKeyW and the scan field in keyboard messages in sync.
use super::*;
use pocket_kernel::gapi::{POCKET_PC_BUTTONS, VK_RETURN};

// Index is the unprefixed scan code. Zero means no mapping.
const KEYS: &[u8] = &[
    0, 0x1b, b'1', b'2', b'3', b'4', b'5', b'6', b'7', b'8', b'9', b'0', 0xbd, 0xbb, 8, 9, b'Q',
    b'W', b'E', b'R', b'T', b'Y', b'U', b'I', b'O', b'P', 0xdb, 0xdd, 13, 0xa2, b'A', b'S', b'D',
    b'F', b'G', b'H', b'J', b'K', b'L', 0xba, 0xde, 0xc0, 0xa0, 0xdc, b'Z', b'X', b'C', b'V', b'B',
    b'N', b'M', 0xbc, 0xbe, 0xbf, 0xa1, 0x6a, 0xa4, 32, 0x14, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75,
    0x76, 0x77, 0x78, 0x79, 0x90, 0x91, 0x24, 0x26, 0x21, 0x6d, 0x25, 0x0c, 0x27, 0x6b, 0x23, 0x28,
    0x22, 0x2d, 0x2e, 0, 0, 0xe2, 0x7a, 0x7b,
];
const EXTENDED: &[(u32, u32)] = &[
    (0xe01c, 13),
    (0xe01d, 0xa3),
    (0xe035, 0x6f),
    (0xe037, 0x2c),
    (0xe038, 0xa5),
    (0xe05b, 0x5b),
    (0xe05c, 0x5c),
    (0xe05d, 0x5d),
    (0xe11d, 0x13),
];

// OEM layout for the standalone PDA. The centre switch is a handheld
// Action key, separate from a typing keyboard's Enter (Set 1, 0x1c).
// Extended launch and phone keys retain E0 to distinguish them from letters.
const PDA_KEYS: &[(u32, u32)] = &[
    (0xf2, VK_RETURN as u32),
    (0xe06c, POCKET_PC_BUTTONS[0] as u32), // Mail
    (0xe06d, POCKET_PC_BUTTONS[1] as u32), // Media
    (0xe021, POCKET_PC_BUTTONS[2] as u32), // Calculator
    (0xe032, POCKET_PC_BUTTONS[3] as u32), // Browser home
    (0xe012, 0x72),                        // HPD phone key (VK_TTALK shares VK_F3)
];

fn device_keys(kernel: &KernelState) -> &'static [(u32, u32)] {
    if kernel.standalone_pocket_pc() {
        PDA_KEYS
    } else {
        &[]
    }
}

fn scan(kernel: &KernelState, vk: u32) -> u32 {
    if let Some(&(code, _)) = device_keys(kernel).iter().find(|&&(_, key)| key == vk) {
        return code;
    }
    match vk {
        0 => 0,
        0x10..=0x12 => scan(kernel, 0xa0 + (vk - 0x10) * 2),
        0x60..=0x69 => {
            [0x52, 0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49][(vk - 0x60) as usize]
        }
        0x6e => 0x53,
        0x21..=0x28 | 0x2d | 0x2e => 0xe000 | base_scan(vk),
        _ => {
            let code = base_scan(vk);
            if code != 0 {
                code
            } else {
                EXTENDED
                    .iter()
                    .find(|(_, key)| *key == vk)
                    .map_or(0, |(s, _)| *s)
            }
        }
    }
}

fn base_scan(vk: u32) -> u32 {
    KEYS.iter().position(|&k| u32::from(k) == vk).unwrap_or(0) as u32
}

fn from_scan(kernel: &KernelState, code: u32) -> u32 {
    if let Some((_, key)) = device_keys(kernel)
        .iter()
        .chain(EXTENDED)
        .find(|(s, _)| *s == code)
    {
        return *key;
    }
    let key = KEYS.get((code & 255) as usize).copied().unwrap_or(0);
    match code >> 8 {
        0 => key.into(),
        0xe0 if matches!(key, 0x21..=0x28 | 0x2d | 0x2e) => key.into(),
        _ => 0,
    }
}

fn character(vk: u32) -> u32 {
    match vk {
        8 | 9 | 13 | 27 | 32 | 0x30..=0x39 | 0x41..=0x5a => vk,
        0x60..=0x69 => vk - 0x30,
        0x6a..=0x6f => vk - 0x40,
        0xba..=0xc0 => b";=,-./`"[(vk - 0xba) as usize].into(),
        0xdb..=0xde => b"[\\]'"[(vk - 0xdb) as usize].into(),
        _ => 0,
    }
}

pub(super) fn map_virtual_key(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let code = ctx.arg_u32(0)?;
    let result = match ctx.arg_u32(1)? {
        0 => scan(ctx.kernel, code) & 255,
        1 => match from_scan(ctx.kernel, code) {
            key @ 0xa0..=0xa5 => 0x10 + (key - 0xa0) / 2,
            key => key,
        },
        2 => character(code),
        3 => from_scan(ctx.kernel, code),
        4 => scan(ctx.kernel, code),
        _ => 0,
    };
    Ok(DispatchOutcome::ReturnedR0(result))
}

pub(super) fn key_lparam(kernel: &KernelState, vk: u16) -> u32 {
    let code = scan(kernel, vk.into());
    1 | ((code & 255) << 16) | (u32::from(code >> 8 == 0xe0) << 24)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    #[test]
    fn translations_preserve_modifiers_and_reject_unknown_codes() {
        let (mut cpu, mut k, mut d) = setup();
        for (code, mode, expected) in [
            (0x41, 0, 0x1e),
            (0x1e, 1, 0x41),
            (0x41, 2, 0x41),
            (0xba, 2, 59),
            (0x36, 1, 0x10),
            (0x36, 3, 0xa1),
            (0xe01d, 3, 0xa3),
            (0x11, 0, 0x1d),
            (0x25, 4, 0xe04b),
            (0x4b, 1, 0x25),
            (0, 1, 0),
            (0x10041, 0, 0),
            (0x41, 9, 0),
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "MapVirtualKeyW",
                    &[code, mode]
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
    }
}
