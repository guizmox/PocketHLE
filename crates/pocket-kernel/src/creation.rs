//! Synchronous CreateWindow continuations. Normal returns and non-local
//! unwinds release the same allocation and restore the same parent state.
use super::{CreateStage, Heap, WindowCallbackFrame};
use std::collections::HashMap;
#[derive(Default)]
pub struct WindowCreation {
    /// Registers of the `CreateWindowExW` / `ShowWindow` call we
    /// interrupted to run the guest's `WndProc` synchronously. See
    /// [`CreateStage`].
    pub(super) frame: Option<WindowCallbackFrame>,
    /// HWND being initialized by the current synchronous WM_CREATE callback.
    pub(super) hwnd: u32,
    /// Suspended outer window callbacks when a WM_CREATE creates another window.
    /// Each entry preserves the outer API continuation, callback kind and HWND.
    pub(super) stack: Vec<(WindowCallbackFrame, CreateStage, u32)>,
    /// CREATESTRUCT buffers owned by synchronous (thread, saved SP, HWND) callbacks.
    pub(super) scratch: HashMap<(usize, u32, u32), u32>,
    /// Which leg of the synchronous window-creation message sequence is
    /// in flight inside the guest `WndProc`.
    pub(super) stage: CreateStage,
}

impl WindowCreation {
    pub fn frame(&self) -> Option<WindowCallbackFrame> {
        self.frame
    }
    pub fn hwnd(&self) -> u32 {
        self.hwnd
    }
    pub fn stage(&self) -> CreateStage {
        self.stage
    }
    pub fn depth(&self) -> usize {
        self.stack.len()
    }
    pub fn scratch(&self, key: &(usize, u32, u32)) -> Option<&u32> {
        self.scratch.get(key)
    }
    pub fn advance(&mut self, stage: CreateStage) {
        debug_assert!(self.frame.is_some() && stage != CreateStage::Idle);
        self.stage = stage;
    }
    fn suspend(&mut self) {
        if let Some(frame) = self.frame.take() {
            self.stack.push((frame, self.stage, self.hwnd));
        }
    }
    pub fn enter(
        &mut self,
        frame: WindowCallbackFrame,
        stage: CreateStage,
        hwnd: u32,
        buffer: Option<u32>,
    ) {
        self.suspend();
        if let Some(address) = buffer {
            self.scratch.insert((frame.thread, frame.sp, hwnd), address);
        }
        self.frame = Some(frame);
        self.stage = stage;
        self.hwnd = hwnd;
    }
    /// Sleep may suspend a different thread with the same stack pointer.
    pub fn select(&mut self, thread: usize) {
        if self.frame.is_some_and(|f| f.thread == thread) {
            return;
        }
        if let Some(index) = self.stack.iter().rposition(|(f, _, _)| f.thread == thread) {
            let (frame, stage, hwnd) = self.stack.remove(index);
            self.enter(frame, stage, hwnd, None);
        }
    }
    pub fn leave(&mut self, heap: &mut Heap) {
        if let Some(frame) = self.frame.take() {
            if let Some(buffer) = self.scratch.remove(&(frame.thread, frame.sp, self.hwnd)) {
                heap.free(buffer);
            }
        }
        if let Some((frame, stage, hwnd)) = self.stack.pop() {
            self.frame = Some(frame);
            self.stage = stage;
            self.hwnd = hwnd;
        } else {
            self.stage = CreateStage::Idle;
            self.hwnd = 0;
        }
    }
}
#[test]
fn same_stack_pointer_does_not_confuse_callback_owners() {
    let mut kernel = crate::test_support::fresh_kernel();
    let callback = |thread| WindowCallbackFrame {
        thread,
        frame: crate::GuestCallFrame {
            args: [0; 4],
            lr: 0,
            sp: 0x8000,
        },
    };
    let c = &mut kernel.creation;
    c.enter(callback(1), CreateStage::Create, 11, None);
    c.enter(callback(2), CreateStage::Size, 22, None);
    c.select(1);
    assert_eq!((c.hwnd(), c.stage()), (11, CreateStage::Create));
    c.select(3);
    assert_eq!(c.hwnd(), 11);
    c.leave(&mut kernel.heap);
    assert_eq!((c.hwnd(), c.stage()), (22, CreateStage::Size));
    c.leave(&mut kernel.heap);
    assert_eq!((c.hwnd(), c.stage()), (0, CreateStage::Idle));
    assert!(c.frame().is_none());
}
