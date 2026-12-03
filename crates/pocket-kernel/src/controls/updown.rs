//! Numeric controls own scalar state; notification/text buffers belong to callbacks.
use super::*;
use std::collections::{BTreeMap, VecDeque};
pub const SCRATCH_BYTES: u32 = 52;
pub const MAX_FRAMES: usize = 128;
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpDownState {
    pub buddy: u32,
    pub lower: i32,
    pub upper: i32,
    pub position: i32,
    pub base: u32,
    pub increment: u32,
    pub aligned_buddy: u32,
}
impl Default for UpDownState {
    fn default() -> Self {
        Self {
            buddy: 0,
            lower: 0,
            upper: 100,
            position: 0,
            base: 10,
            increment: 1,
            aligned_buddy: 0,
        }
    }
}
impl UpDownState {
    pub fn clamp(&self, value: i32) -> i32 {
        value.clamp(self.lower.min(self.upper), self.lower.max(self.upper))
    }
    pub fn step(&self, delta: i32, wrap: bool) -> i32 {
        let n = i64::from(self.position) + i64::from(delta);
        let lo = i64::from(self.lower.min(self.upper));
        let hi = i64::from(self.lower.max(self.upper));
        if wrap {
            (lo + (n - lo).rem_euclid(hi - lo + 1)) as i32
        } else {
            n.clamp(lo, hi) as i32
        }
    }
    pub fn text(&self, thousands: bool) -> String {
        if self.base == 16 {
            return format!("{:X}", self.position as u32);
        }
        let input = self.position.to_string();
        if !thousands {
            return input;
        }
        let mut output = String::new();
        let digits = input.trim_start_matches('-');
        if self.position < 0 {
            output.push('-');
        }
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                output.push(',');
            }
            output.push(c);
        }
        output
    }
    pub fn parse(&self, input: &str) -> Option<i32> {
        let input = input.trim();
        let value = if self.base == 16 {
            let digits = input
                .strip_prefix("0x")
                .or_else(|| input.strip_prefix("0X"))
                .unwrap_or(input);
            u32::from_str_radix(digits, 16)
                .ok()
                .map(|n| n as i32)
                .or_else(|| i32::from_str_radix(digits, 16).ok())?
        } else {
            if input.contains(',') {
                let chunks: Vec<_> = input.trim_start_matches(['-', '+']).split(',').collect();
                if !(1..=3).contains(&chunks[0].len())
                    || chunks.iter().skip(1).any(|s| s.len() != 3)
                    || chunks
                        .iter()
                        .any(|s| !s.bytes().all(|c| c.is_ascii_digit()))
                {
                    return None;
                }
            }
            input.replace(',', "").parse().ok()?
        };
        (self.clamp(value) == value).then_some(value)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Stage {
    Notify,
    Resize,
    Buddy,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpDownFrame {
    pub thread: usize,
    pub thunk: u32,
    pub frame: crate::GuestCallFrame,
    pub hwnd: u32,
    pub scratch: u32,
    pub result: u32,
    pub stage: Stage,
    pub modal: bool,
    pub scroll: bool,
    pub resize: VecDeque<(u32, Option<(i32, i32)>)>,
}
impl ChildWindow {
    pub(super) fn updown_action(&self, forward: bool) -> ControlAction {
        let delta = if forward { 1 } else { -1 }
            * if self.updown.upper >= self.updown.lower {
                1
            } else {
                -1
            };
        ControlAction::Notify {
            parent: self.parent,
            id: self.id,
            hwnd: self.hwnd,
            code: (-722i32) as u32,
            index: delta,
        }
    }
    pub(super) fn render_updown(&self, surf: &mut Surface<'_>) {
        for n in 0..2 {
            let (x, y, w, h, arrow) = if self.style & 0x40 != 0 {
                (
                    self.x + n * self.w / 2,
                    self.y,
                    self.w / 2,
                    self.h,
                    if n == 0 { 2 } else { 3 },
                )
            } else {
                (
                    self.x,
                    self.y + n * self.h / 2,
                    self.w,
                    self.h / 2,
                    n as u32,
                )
            };
            crate::gdi_frame::draw_frame_control(
                surf,
                [x, y, x.saturating_add(w), y.saturating_add(h)],
                3,
                arrow | if self.enabled { 0 } else { 0x100 },
            );
        }
    }
}
impl Controls {
    pub fn snapshot_updown(&self) -> BTreeMap<u32, UpDownState> {
        self.children
            .iter()
            .filter(|c| c.class == ControlClass::UpDown)
            .map(|c| (c.hwnd, c.updown.clone()))
            .collect()
    }
    pub fn validate_updown(&self, states: &BTreeMap<u32, UpDownState>) -> Result<(), String> {
        if states.len()
            != self
                .children
                .iter()
                .filter(|c| c.class == ControlClass::UpDown)
                .count()
        {
            return Err("checkpoint lacks numeric-control state".into());
        }
        for (&hwnd, s) in states {
            let Some(c) = self.get(hwnd).filter(|c| c.class == ControlClass::UpDown) else {
                return Err("invalid numeric-control owner".into());
            };
            if !matches!(s.base, 10 | 16)
                || s.increment == 0
                || s.increment > i32::MAX as u32
                || s.position != s.clamp(s.position)
                || (s.buddy != 0
                    && self
                        .get(s.buddy)
                        .is_none_or(|b| b.class != ControlClass::Edit || b.parent != c.parent))
                || (s.aligned_buddy != 0 && s.aligned_buddy != s.buddy)
            {
                return Err("invalid checkpoint numeric-control data".into());
            }
        }
        Ok(())
    }
    pub fn restore_updown(&mut self, states: BTreeMap<u32, UpDownState>) {
        for (hwnd, state) in states {
            if let Some(c) = self.get_mut(hwnd) {
                c.updown = state;
            }
        }
    }
    pub fn owns_updown_scratch(&self, pointer: u32) -> bool {
        self.updown_frames
            .iter()
            .any(|f| f.scratch != 0 && f.scratch == pointer)
    }
    pub fn retire_updown_frames(
        &mut self,
        heap: &mut crate::Heap,
        keep: impl Fn(&UpDownFrame) -> bool,
    ) {
        self.updown_frames.retain(|f| {
            if keep(f) {
                true
            } else {
                if f.scratch != 0 {
                    heap.free(f.scratch);
                }
                false
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_signed_range_wrap_and_grouped_minimum_do_not_overflow() {
        let mut s = UpDownState {
            lower: i32::MIN,
            upper: i32::MAX,
            position: i32::MAX,
            ..Default::default()
        };
        assert_eq!(s.step(1, true), i32::MIN);
        assert_eq!(s.step(1, false), i32::MAX);
        s.position = i32::MIN;
        assert_eq!(s.step(-1, true), i32::MAX);
        assert_eq!(s.text(true), "-2,147,483,648");
        assert_eq!(s.parse(&s.text(true)), Some(i32::MIN));
        for bad in ["1,,000", "1,00", "1234,567", "+-1", "1,2,345"] {
            assert_eq!(s.parse(bad), None);
        }
        s.base = 16;
        assert_eq!(s.text(false), "80000000");
        assert_eq!(s.parse("0x80000000"), Some(i32::MIN));
    }
    #[test]
    fn buddy_arrow_interception_preserves_edit_caret_keys_and_destroy_detaches_it() {
        let mut c = Controls::default();
        let edit = c.create(
            0,
            ControlClass::Edit,
            1,
            "12".into(),
            0x50010000,
            0,
            0,
            100,
            20,
        );
        let spin = c.create(
            0,
            ControlClass::UpDown,
            2,
            String::new(),
            0x50010020,
            100,
            0,
            20,
            20,
        );
        c.get_mut(spin).unwrap().updown.buddy = edit;
        c.focus = edit;
        assert!(matches!(c.key_down(0x26),Some(ControlAction::Notify{hwnd,..}) if hwnd==spin));
        assert!(!matches!(c.key_down(0x25),Some(ControlAction::Notify{hwnd,..}) if hwnd==spin));
        c.destroy(edit);
        assert_eq!(c.get(spin).unwrap().updown.buddy, 0);
    }
}
