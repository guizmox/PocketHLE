//! ABI rules shared by list, tab and header items. Narrow list and tab
//! fields historically copy raw bytes. Tree and header text uses the ANSI codec.

pub(super) fn valid_item_index(index: u32, count: usize, insert: bool) -> bool {
    (index as i32) >= 0
        && if insert {
            count < 4096
        } else {
            (index as usize) < count
        }
}

pub(super) fn after_delete(current: Option<usize>, removed: usize) -> Option<usize> {
    current
        .filter(|&i| i != removed)
        .map(|i| i - usize::from(i > removed))
}

/// Capacity includes the terminator. The returned count excludes it and
/// uses guest code units, including a partial surrogate pair at the boundary.
pub(super) fn item_text(text: &str, capacity: usize, wide: bool) -> (Vec<u8>, u32) {
    if capacity == 0 {
        return (Vec::new(), 0);
    }
    let bytes: Vec<u8> = if wide {
        text.encode_utf16()
            .take(capacity - 1)
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        text.bytes().take(capacity - 1).chain(Some(0)).collect()
    };
    let count = bytes.len() / if wide { 2 } else { 1 } - 1;
    (bytes, count as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertion_can_append_but_never_exceeds_the_item_limit() {
        assert!(valid_item_index(45, 0, true));
        assert!(valid_item_index(4095, 4095, true));
        assert!(!valid_item_index(0, 4096, true));
        assert!(valid_item_index(4095, 4096, false));
        assert!(!valid_item_index(4096, 4096, false));
        for insert in [true, false] {
            assert!(!valid_item_index(u32::MAX, 1, insert));
            assert!(!valid_item_index(0x8000_0000, 1, insert));
        }
    }

    #[test]
    fn deletion_keeps_the_same_item_selected_if_it_survives() {
        for removed in 0..16 {
            let mut ids: Vec<_> = (0..16).collect();
            ids.remove(removed);
            assert_eq!(after_delete(None, removed), None);
            for current in 0..16 {
                assert_eq!(
                    after_delete(Some(current), removed),
                    ids.iter().position(|&id| id == current)
                );
            }
        }
    }

    #[test]
    fn capacity_includes_the_terminator_but_count_excludes_it() {
        for wide in [false, true] {
            assert_eq!(item_text("abc", 0, wide), (vec![], 0));
            assert_eq!(
                item_text("abc", 1, wide),
                (vec![0; if wide { 2 } else { 1 }], 0)
            );
        }
        assert_eq!(item_text("é", 2, false), (vec![0xc3, 0], 1));
        assert_eq!(item_text("é", 3, false), (vec![0xc3, 0xa9, 0], 2));
        assert_eq!(item_text("😀", 2, true), (vec![0x3d, 0xd8, 0, 0], 1));
        assert_eq!(
            item_text("😀", 3, true),
            (vec![0x3d, 0xd8, 0, 0xde, 0, 0], 2)
        );
    }
}
