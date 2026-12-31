//! Guest-visible display ownership and FILE indicators. Snapshot tags are kept
//! in the existing snapshot records, independent of the runtime grouping.
use std::collections::HashMap;
#[derive(Default)]
pub struct DisplaySync {
    /// A concurrent child can take the foreground from its launching parent
    /// once, on first visible output. Inline launches already own the display.
    pub pending_foreground_parent: Option<u32>,
    /// How many frames the guest has presented by writing the raw
    /// framebuffer with a `memcpy` we caught synchronously, rather
    /// than with the plain stores that only the polling read-back in
    /// `sync_guest_framebuffer` can notice. Read by the run loop to
    /// decide how often that poll is worth running; see
    /// `PRESENT_POLL_BACKOFF`.
    pub(super) direct_frames: u64,
    /// Host publication pending after CPU scanline copies. Guest bytes and the
    /// current CPU image already contain the changes. A cold frontend publishes
    /// its first restored image independently, so this is not guest snapshot state.
    pub(super) pending_copy: bool,
    /// Physical GAPI panel layout; false preserves the linear display profile.
    pub(super) column_major: bool,
    /// Frame counter snapshot taken the last time `GXEndDraw`
    /// finished pushing pixels into the host framebuffer. If
    /// `framebuffer.frame_counter` still equals this when the next
    /// `GXBeginDraw` runs, we know no GDI handler has touched the
    /// host fb in the meantime, and we can skip the
    /// host-fb -> guest-fb copy that primes the back-buffer.
    pub(super) pushed_revision: u64,
    /// GXBeginDraw owns guest pixels until GXEndDraw publishes the frame.
    /// Raw framebuffer polling must not expose an unfinished GAPI draw.
    pub(super) drawing: bool,
    /// GAPI suspension preserves the mapping and any retained draw pointer.
    pub(super) suspended: bool,
    pub(super) input_open: bool,
    /// Thread that acquired the active GAPI display pointer. Another thread
    /// yielding cannot declare its unfinished draw complete.
    pub(super) owner: usize,
    /// This display session has declared explicit GXEndDraw frame boundaries.
    pub(super) explicit_present: bool,
    /// Signature of sampled guest framebuffer rows from the last sync.
    pub(super) signature: Option<u64>,
}
#[derive(Default)]
pub struct StreamFlags {
    /// One-byte CRT pushback, separate from raw Win32 file I/O.
    pub(super) pushback: HashMap<u32, u8>,
    /// Sticky CRT FILE error indicators; EOF is not an I/O error.
    pub(super) errors: std::collections::HashSet<u32>,
    /// FILE streams that attempted to read beyond the last byte.
    pub(super) eof: std::collections::HashSet<u32>,
}

impl DisplaySync {
    pub fn direct_frames(&self) -> u64 {
        self.direct_frames
    }
    pub fn count_direct_frame(&mut self) {
        self.direct_frames = self.direct_frames.saturating_add(1);
    }
    pub fn pending_copy(&self) -> bool {
        self.pending_copy
    }
    pub fn defer_copy(&mut self) {
        self.pending_copy = true;
    }
    pub fn discard_copy(&mut self) {
        self.pending_copy = false;
    }
    pub fn use_columns(&mut self, columns: bool) {
        self.column_major = columns;
    }
    pub fn column_major(&self) -> bool {
        self.column_major
    }
    pub fn pushed_revision(&self) -> u64 {
        self.pushed_revision
    }
    pub fn mark_pushed(&mut self, revision: u64) {
        self.pushed_revision = revision;
    }
    pub fn readback(&mut self, signature: u64, revision: u64) {
        self.signature = Some(signature);
        self.mark_pushed(revision);
    }
    pub fn suspended(&self) -> bool {
        self.suspended
    }
    pub fn suspend(&mut self) {
        self.suspended = true;
    }
    pub fn resume(&mut self) {
        self.suspended = false;
    }
    pub fn reset_display(&mut self) {
        self.resume();
        self.explicit_present = false;
    }
    pub fn input_open(&self) -> bool {
        self.input_open
    }
    pub fn open_input(&mut self) {
        self.input_open = true;
    }
    pub fn close_input(&mut self) {
        self.input_open = false;
    }
    pub fn drawing(&self) -> bool {
        self.drawing
    }
    pub fn owner(&self) -> usize {
        self.owner
    }
    pub fn begin_draw(&mut self, thread: usize) {
        self.drawing = true;
        self.owner = thread;
    }
    pub fn end_draw(&mut self) {
        self.drawing = false;
    }
    pub fn publish_draw(&mut self) {
        self.explicit_present = true;
        self.end_draw();
    }
    pub fn explicit_present(&self) -> bool {
        self.explicit_present
    }
}
impl StreamFlags {
    pub fn has_byte(&self, h: u32) -> bool {
        self.pushback.contains_key(&h)
    }
    pub fn take_byte(&mut self, h: u32) -> Option<u8> {
        self.pushback.remove(&h)
    }
    pub fn push_byte(&mut self, h: u32, b: u8) {
        self.pushback.insert(h, b);
    }
    pub fn unget(&mut self, h: u32, b: u8) {
        self.clear_end(h);
        self.push_byte(h, b);
    }
    pub fn at_end(&self, h: u32) -> bool {
        self.eof.contains(&h)
    }
    pub fn reach_end(&mut self, h: u32) {
        self.eof.insert(h);
    }
    pub fn clear_end(&mut self, h: u32) {
        self.eof.remove(&h);
    }
    pub fn failed(&self, h: u32) -> bool {
        self.errors.contains(&h)
    }
    pub fn fail(&mut self, h: u32) {
        self.errors.insert(h);
    }
    pub fn clear_error(&mut self, h: u32) {
        self.errors.remove(&h);
    }
    /// A successful seek discards pushback and EOF, but retains sticky errors.
    pub fn reposition(&mut self, h: u32) {
        self.take_byte(h);
        self.clear_end(h);
    }
    pub(super) fn close(&mut self, h: u32) {
        self.reposition(h);
        self.clear_error(h);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suspend_does_not_transfer_draw_ownership() {
        let mut d = DisplaySync::default();
        d.begin_draw(7);
        d.suspend();
        d.resume();
        assert!(d.drawing());
        assert_eq!(d.owner(), 7);
        d.publish_draw();
        assert!(!d.drawing());
        assert!(d.explicit_present());
        d.reset_display();
        assert!(!d.explicit_present());
    }
    #[test]
    fn seek_unget_and_close_have_distinct_stream_semantics() {
        let mut f = StreamFlags::default();
        f.fail(1);
        f.reach_end(1);
        f.reach_end(2);
        f.unget(1, 42);
        assert!(!f.at_end(1));
        assert!(f.has_byte(1));
        f.reposition(1);
        assert!(!f.has_byte(1));
        assert!(f.failed(1));
        f.close(1);
        assert!(!f.failed(1));
        assert!(f.at_end(2));
    }
}
