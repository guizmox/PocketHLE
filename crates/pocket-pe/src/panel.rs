//! Display evidence in native ARM code.
//!
//! `CEUX/HI_RES_AWARE` declares that a program accepts high-resolution
//! coordinates, but not which panel its artwork targets. Games built only for
//! 480x800 phones often omit the flag and never check the screen they get.
//! They index a WVGA layout on every other display and can crash there.

/// Instructions between the two halves of one screen size.
const WINDOW: usize = 8;
/// A single pair is often a table entry in a program that supports many sizes.
const MIN_PAIRS: usize = 4;

/// Value of an unconditional ARM `mov rd, #imm` or `cmp rn, #imm`.
fn immediate(word: u32) -> Option<u32> {
    if word >> 28 != 0xe || (word >> 25) & 7 != 1 || !matches!((word >> 21) & 15, 10 | 13) {
        return None;
    }
    Some((word & 0xff).rotate_right(((word >> 8) & 15) * 2))
}

/// True when the code repeatedly pairs 480 with 800 and never mentions the
/// 640 of a VGA panel. Such a program has no layout for a Pocket PC display.
pub(crate) fn wvga_only<'a>(code: impl IntoIterator<Item = &'a [u8]>) -> bool {
    let mut pairs = 0;
    for section in code {
        let mut last: Option<(usize, u32)> = None;
        for (index, word) in section.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes(word.try_into().unwrap());
            match immediate(word) {
                Some(640) => return false,
                Some(value @ (480 | 800)) => {
                    let paired =
                        last.is_some_and(|(at, other)| other != value && index - at <= WINDOW);
                    pairs += usize::from(paired);
                    last = (!paired).then_some((index, value));
                }
                _ => {}
            }
        }
    }
    pairs >= MIN_PAIRS
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOV_480: u32 = 0xe3a0_0e1e;
    const MOV_800: u32 = 0xe3a0_1e32;
    const CMP_640: u32 = 0xe350_0d0a;
    const NOP: u32 = 0xe1a0_0000;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn repeated_wvga_pairs_identify_a_wvga_only_program() {
        assert_eq!(immediate(MOV_480), Some(480));
        assert_eq!(immediate(MOV_800), Some(800));
        assert_eq!(immediate(CMP_640), Some(640));
        assert_eq!(immediate(NOP), None);
        let code = bytes(&[MOV_480, NOP, MOV_800, NOP].repeat(4));
        assert!(wvga_only([code.as_slice()]));
        // Two code sections contribute to the same evidence.
        assert!(wvga_only([&code[..32], &code[32..]]));
    }

    #[test]
    fn single_tables_vga_support_and_distant_values_are_not_evidence() {
        assert!(!wvga_only([bytes(&[MOV_480, MOV_800]).as_slice()]));
        assert!(!wvga_only([bytes(&[MOV_480; 40]).as_slice()]));
        let mut vga = [MOV_480, MOV_800].repeat(8);
        vga.push(CMP_640);
        assert!(!wvga_only([bytes(&vga).as_slice()]));
        let mut distant = vec![MOV_480];
        distant.extend([NOP; WINDOW]);
        distant.push(MOV_800);
        distant.extend([NOP; WINDOW]);
        assert!(!wvga_only([bytes(&distant.repeat(8)).as_slice()]));
    }
}
