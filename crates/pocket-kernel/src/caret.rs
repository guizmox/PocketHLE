//! Thread-owned native carets are presentation overlays, never guest framebuffer pixels.
use crate::gdi::Surface;
use std::{collections::BTreeMap, time::Instant};
pub const MAX_PIXELS: usize = 1024 * 1024;
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Caret {
    pub hwnd: u32,
    pub position: (i32, i32),
    pub size: (u32, u32),
    pub hidden: u32,
    pub gray: bool,
    pub mask: Option<Vec<u16>>,
    pub elapsed_ms: u64,
    #[serde(skip, default = "Instant::now")]
    pub epoch: Instant,
}
impl Caret {
    pub fn shown(&self, now: Instant, blink: u32) -> bool {
        self.hidden == 0
            && (blink == u32::MAX
                || (self.elapsed_ms.saturating_add(
                    now.saturating_duration_since(self.epoch)
                        .as_millis()
                        .min(u128::from(u64::MAX)) as u64,
                ) / u64::from(blink.max(1)))
                .is_multiple_of(2))
    }
    pub fn render(&self, s: &mut Surface<'_>, origin: (i32, i32), clip: [i32; 4]) {
        let (w, h) = s.dimensions();
        let x0 = origin.0.saturating_add(self.position.0);
        let y0 = origin.1.saturating_add(self.position.1);
        let left = x0.max(clip[0]).max(0);
        let top = y0.max(clip[1]).max(0);
        let right = x0
            .saturating_add(self.size.0 as i32)
            .min(clip[2])
            .min(w as i32);
        let bottom = y0
            .saturating_add(self.size.1 as i32)
            .min(clip[3])
            .min(h as i32);
        for y in top..bottom {
            for x in left..right {
                let (cx, cy) = (
                    (i64::from(x) - i64::from(x0)) as usize,
                    (i64::from(y) - i64::from(y0)) as usize,
                );
                if self.gray && !(cx + cy).is_multiple_of(2) {
                    continue;
                }
                let mask = self
                    .mask
                    .as_ref()
                    .map_or(u16::MAX, |m| m[cy * self.size.0 as usize + cx]);
                let at = (y as usize * w as usize + x as usize) * 2;
                let pixels = s.pixels();
                let old = u16::from_le_bytes([pixels[at], pixels[at + 1]]);
                s.put_pixel(x, y, old ^ mask);
            }
        }
    }
    pub fn reset_blink(&mut self) {
        self.elapsed_ms = 0;
        self.epoch = Instant::now();
    }
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Carets {
    pub threads: BTreeMap<usize, Caret>,
    pub blink_ms: u32,
    #[serde(skip)]
    pub revision: u64,
}
impl Default for Carets {
    fn default() -> Self {
        Self {
            threads: BTreeMap::new(),
            blink_ms: 500,
            revision: 0,
        }
    }
}
impl Carets {
    pub fn snapshot(&self) -> Self {
        let mut s = self.clone();
        let now = Instant::now();
        for c in s.threads.values_mut() {
            c.elapsed_ms = c.elapsed_ms.saturating_add(
                now.saturating_duration_since(c.epoch)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            );
            c.epoch = now;
        }
        s
    }
    pub fn validate(
        &self,
        window: impl Fn(u32) -> Option<usize>,
        thread: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        if self.blink_ms == 0 || self.threads.len() > 256 {
            return Err("invalid checkpoint caret settings".into());
        }
        let mut pixels = 0usize;
        for (&owner, c) in &self.threads {
            let count = c.size.0 as u64 * c.size.1 as u64;
            if !thread(owner)
                || window(c.hwnd) != Some(owner)
                || c.size.0 == 0
                || c.size.1 == 0
                || count > MAX_PIXELS as u64
                || c.mask.as_ref().is_some_and(|m| m.len() as u64 != count)
            {
                return Err("invalid checkpoint caret owner or bitmap".into());
            }
            pixels = pixels.saturating_add(c.mask.as_ref().map_or(0, Vec::len));
        }
        if pixels > MAX_PIXELS * 8 {
            return Err("checkpoint caret bitmap quota exceeded".into());
        }
        Ok(())
    }
}
