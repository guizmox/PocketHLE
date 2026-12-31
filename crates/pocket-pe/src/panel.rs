//! Conservative screen-size hints for the launcher. Repeated dimensions
//! are evidence of a layout, never a declaration of supported hardware.

use crate::{machine, subsystem};

const WINDOW: usize = 8;
const MIN_PAIRS: usize = 4;

// Restrict the scan to unconditional A32 MOV and CMP immediates. Check the
// reserved register fields and S bit so that e.g. MOVW cannot look like CMP.
fn dimension(word: u32) -> Option<(u32, u32)> {
    let reg = if word & 0xffff_0000 == 0xe3a0_0000 {
        (word >> 12) & 15
    } else if word & 0xfff0_f000 == 0xe350_0000 {
        (word >> 16) & 15
    } else {
        return None;
    };
    (reg < 13).then(|| ((word & 255).rotate_right(((word >> 8) & 15) * 2), reg))
}

/// Both loaded images and catalogue metadata pass executable sections with
/// their original RVAs. Never join evidence across section boundaries.
pub(super) fn likely_wvga<'a>(
    machine: u16,
    subsystem: u16,
    entry: u32,
    managed: bool,
    sections: impl IntoIterator<Item = (u32, &'a [u8])>,
) -> bool {
    if managed
        || machine != machine::ARM
        || subsystem != subsystem::WINDOWS_CE_GUI
        || entry == 0
        || !entry.is_multiple_of(4)
    {
        return false;
    }
    let mut pairs = 0;
    let mut has_entry = false;
    for (rva, bytes) in sections {
        if !rva.is_multiple_of(4) || bytes.len() < 4 {
            continue;
        }
        has_entry |= entry
            .checked_sub(rva)
            .is_some_and(|offset| (offset as usize) <= bytes.len() - 4);
        let mut last = None;
        for (index, chunk) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let word = u32::from_le_bytes(*chunk);
            // Branches, BX and stack returns end a local sequence.
            if word & 0x0e00_0000 == 0x0a00_0000
                || word & 0x0fff_fff0 == 0x012f_ff10
                || word & 0x0fff_8000 == 0x08bd_8000
            {
                last = None;
                continue;
            }
            let Some((value, register)) = dimension(word) else {
                continue;
            };
            if value == 640 {
                return false;
            }
            if !matches!(value, 240 | 320 | 400 | 480 | 800) {
                continue;
            }
            if let Some((at, other, previous)) = last {
                if index - at <= WINDOW && previous != register {
                    match (value.min(other), value.max(other)) {
                        (240, 320 | 400) | (320, 480) => return false,
                        (480, 800) => {
                            pairs += 1;
                            last = None;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            last = Some((index, value, register));
        }
    }
    has_entry && pairs >= MIN_PAIRS
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: u32 = 0xe3a0_0e1e;
    const HEIGHT: u32 = 0xe3a0_1e32;

    fn detect(words: &[u32]) -> bool {
        let bytes: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        likely_wvga(
            machine::ARM,
            subsystem::WINDOWS_CE_GUI,
            0x1000,
            false,
            [(0x1000, bytes.as_slice())],
        )
    }

    #[test]
    fn pairs_need_independent_registers_and_local_code() {
        assert!(detect(&[WIDTH, HEIGHT].repeat(4)));
        assert!(detect(&[0xe351_0e32, 0xe350_0e1e].repeat(4)));
        assert!(!detect(&[WIDTH, HEIGHT].repeat(3)));
        assert!(!detect(&[WIDTH, 0xe3a0_0e32].repeat(4)));
        assert!(!detect(
            &[WIDTH, 0xea00_0000, HEIGHT, 0xe12f_ff1e].repeat(4)
        ));
        let mut distant = vec![WIDTH];
        distant.extend([0; WINDOW]);
        distant.push(HEIGHT);
        distant.extend([0; WINDOW]);
        assert!(!detect(&distant.repeat(4)));
        assert!(dimension(0xe340_0e1e).is_none());
    }

    #[test]
    fn only_native_arm_with_a_mapped_aligned_entry_qualifies() {
        let code: Vec<_> = [WIDTH, HEIGHT]
            .repeat(4)
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        let hint = |machine, entry, managed| {
            likely_wvga(
                machine,
                subsystem::WINDOWS_CE_GUI,
                entry,
                managed,
                [(0x1000, &code[..16]), (0x2000, &code[16..])],
            )
        };
        assert!(hint(machine::ARM, 0x1000, false));
        assert!(!hint(machine::ARM, 0x1000, true));
        assert!(!hint(machine::ARM, 0x1001, false));
        assert!(!hint(machine::ARM, 0x3000, false));
        for other in [
            machine::THUMB,
            machine::ARMNT,
            machine::MIPS_R4000,
            machine::I386,
        ] {
            assert!(!hint(other, 0x1000, false));
        }
    }

    #[test]
    fn competing_layouts_veto_a_late_or_early_match() {
        for other in [
            &[0xe350_0d0a][..],
            &[0xe3a0_00f0, 0xe3a0_1d05],
            &[0xe3a0_1d05, WIDTH],
        ] {
            let pairs = [WIDTH, HEIGHT].repeat(4);
            assert!(!detect(&[pairs.as_slice(), other].concat()));
            assert!(!detect(&[other, pairs.as_slice()].concat()));
        }
    }
}
