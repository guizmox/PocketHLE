//! Local value types and virtual overrides in the current assembly.
use super::{coded_width, read_index, word, Assembly};

impl Assembly<'_> {
    fn base_type(&self, index: usize) -> Option<usize> {
        let width = coded_width(&self.rows, 2, &[2, 1, 27]);
        read_index(self.type_row(index)?, 4 + 2 * self.string_size, width)
    }
    pub(crate) fn record_type(&self, token: u32) -> bool {
        if token >> 24 != 2 {
            return false;
        }
        let Some(index) = ((token & 0xffffff) as usize).checked_sub(1) else {
            return false;
        };
        self.base_type(index).is_some_and(|base| {
            base & 3 == 1 && self.external(base >> 2) == Some(("System", "ValueType"))
        })
    }
    pub(crate) fn record_constructor(&self, token: u32) -> bool {
        self.declaring_type(token)
            .is_some_and(|index| self.record_type(0x02000001 + index as u32))
    }
    pub(crate) fn instance_of(&self, ctor: u32, ty: u32) -> Option<bool> {
        let mut i = self.declaring_type(ctor)?;
        for _ in 0..64 {
            if ty == 0x02000001 + i as u32 {
                return Some(true);
            }
            let base = self.base_type(i)?;
            if base & 3 != 0 {
                return Some(false);
            }
            i = (base >> 2).checked_sub(1)?;
        }
        None
    }
    pub(crate) fn virtual_target(&self, ctor: u32, method: u32) -> Option<u32> {
        let flags = word(self.method_row(method)?, 6)?;
        if flags & 0x40 == 0 || flags & 0x20 != 0 {
            return None;
        }
        let owner = self.declaring_type(method)?;
        if !self.instance_of(ctor, 0x02000001 + owner as u32)? {
            return None;
        }
        let row = self.method_row(method)?;
        let name = super::string_at(self.strings, read_index(row, 8, self.string_size)?)?;
        let signature = self.method_signature_blob(method)?;
        let mut i = self.declaring_type(ctor)?;
        for _ in 0..64 {
            if i == owner {
                return None;
            }
            if let Some(target) = self.find_method(i, name, |t| {
                self.method_row(t)
                    .and_then(|r| word(r, 6))
                    .is_some_and(|flags| flags & 0x140 == 0x40)
                    && self.method_signature_blob(t) == Some(signature)
            }) {
                return Some(target);
            }
            let base = self.base_type(i)?;
            if base & 3 != 0 {
                return None;
            }
            i = (base >> 2).checked_sub(1)?;
        }
        None
    }
}
