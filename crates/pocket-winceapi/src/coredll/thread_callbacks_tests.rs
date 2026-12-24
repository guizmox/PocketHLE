//! Interleaved native GUI continuations adapted from the CE desktop implementation.
use super::*;
use pocket_cpu::{stub::StubCpu, Cpu};
const HWND: u32 = 0xdead0080;
fn message(ctx: &mut CallCtx<'_>, hwnd: u32, msg: u32, wp: u32, lp: u32) {
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip([hwnd, msg, wp, lp])
    {
        ctx.cpu.write_reg(reg, value).unwrap();
    }
}
fn paint(state: &mut KernelState, dc: u32, color: u16) {
    let handle = state.gdi.dc(dc).unwrap().selected_bitmap.unwrap();
    let bitmap = state.gdi.bitmap_mut(handle).unwrap();
    let (w, h) = (bitmap.width, bitmap.height);
    Surface::Bitmap(bitmap).fill_rect(0, 0, w as i32, h as i32, color);
}

#[test]
fn interleaved_list_paints_restore_each_threads_call_and_scratch() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut state = tests::fresh_kernel();
    let mut windows = Vec::new();
    for thread in 0..2 {
        let parent = HWND + thread as u32;
        state
            .window_procs
            .insert(parent, 0x6000 + thread as u32 * 0x1000);
        let hwnd = state.controls.create(
            parent,
            ControlClass::ListView,
            10 + thread as u32,
            String::new(),
            0x50000000,
            0,
            0,
            80,
            60,
        );
        state
            .controls
            .get_mut(hwnd)
            .unwrap()
            .list_items
            .push(("Item".into(), 0));
        windows.push(hwnd);
    }
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut state,
        thunk: &thunk,
    };
    let mut scratch = Vec::new();
    let mut dcs = Vec::new();
    for (thread, &hwnd) in windows.iter().enumerate() {
        ctx.kernel.current_thread = thread;
        message(&mut ctx, hwnd, WM_PAINT, 0, 17 + thread as u32);
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu
            .write_reg(ArmReg::Lr, 0x8000 + thread as u32 * 0x1000)
            .unwrap();
        assert_eq!(
            list_paint::paint(&mut ctx, hwnd).unwrap(),
            DispatchOutcome::JumpTo(0x6000 + thread as u32 * 0x1000)
        );
        let pointer = ctx.cpu.read_reg(ArmReg::R3).unwrap();
        scratch.push(pointer);
        let dc = ctx.cpu.read_u32_le(pointer + 16).unwrap();
        dcs.push(dc);
        paint(ctx.kernel, dc, 0x1234 + thread as u16);
    }
    // Explorer's folder thread returns while the desktop's later paint is
    // still parked. A global last() would miss the folder continuation.
    ctx.kernel.current_thread = 0;
    ctx.cpu.write_reg(ArmReg::Sp, 0x17f0).unwrap();
    assert_eq!(list_paint::resume(&mut ctx).unwrap(), None);
    assert_eq!(ctx.kernel.gdi.list_paint_frames.len(), 2);
    for thread in 0..2 {
        ctx.kernel.current_thread = thread;
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 4).unwrap(); // CDRF_SKIPDEFAULT
        assert_eq!(
            list_paint::resume(&mut ctx).unwrap(),
            Some(DispatchOutcome::ReturnedR0(0))
        );
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip([windows[thread], WM_PAINT, 0, 17 + thread as u32])
        {
            assert_eq!(ctx.cpu.read_reg(reg).unwrap(), value);
        }
        assert_eq!(
            ctx.cpu.read_reg(ArmReg::Sp).unwrap(),
            0x1800 + thread as u32 * 0x1000
        );
        assert_eq!(
            ctx.cpu.read_reg(ArmReg::Lr).unwrap(),
            0x8000 + thread as u32 * 0x1000
        );
        assert_eq!(ctx.kernel.heap.msize(scratch[thread]), None);
        let bitmap = ctx
            .kernel
            .gdi
            .bitmap(
                ctx.kernel
                    .gdi
                    .dc(dcs[thread])
                    .unwrap()
                    .selected_bitmap
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            u16::from_le_bytes(bitmap.pixels[..2].try_into().unwrap()),
            0x1234 + thread as u16
        );
        if thread == 0 {
            assert_eq!(ctx.kernel.gdi.list_paint_frames.len(), 1);
            assert_eq!(ctx.kernel.gdi.list_paint_frames[0].thread, 1);
            assert_eq!(ctx.kernel.heap.msize(scratch[1]), Some(2108));
        }
    }
    assert!(ctx.kernel.gdi.list_paint_frames.is_empty());
}

#[test]
fn interleaved_control_color_callbacks_keep_the_other_threads_dc_alive() {
    let mut cpu = StubCpu::new();
    let mut state = tests::fresh_kernel();
    let mut windows = Vec::new();
    for thread in 0..2 {
        let parent = HWND + thread as u32;
        state
            .window_procs
            .insert(parent, 0x6000 + thread as u32 * 0x1000);
        windows.push(state.controls.create(
            parent,
            ControlClass::Static,
            thread as u32,
            "Label".into(),
            0x50000000,
            0,
            0,
            80,
            20,
        ));
    }
    let brushes = [
        state.gdi.create_solid_brush(0x123456),
        state.gdi.create_solid_brush(0x654321),
    ];
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut state,
        thunk: &thunk,
    };
    let mut dcs = Vec::new();
    for (thread, &hwnd) in windows.iter().enumerate() {
        ctx.kernel.current_thread = thread;
        message(&mut ctx, hwnd, WM_PAINT, 0, 0);
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu
            .write_reg(ArmReg::Lr, 0x8000 + thread as u32 * 0x1000)
            .unwrap();
        assert_eq!(
            control_color::paint(&mut ctx, hwnd, false).unwrap(),
            DispatchOutcome::JumpTo(0x6000 + thread as u32 * 0x1000)
        );
        let dc = ctx.cpu.read_reg(ArmReg::R2).unwrap();
        ctx.kernel.gdi.dc_mut(dc).unwrap().text_color = 0x99 + thread as u32;
        dcs.push(dc);
    }
    for thread in 0..2 {
        ctx.kernel.current_thread = thread;
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R0, brushes[thread]).unwrap();
        assert_eq!(
            control_color::resume(&mut ctx).unwrap(),
            Some(DispatchOutcome::ReturnedR0(0))
        );
        let control = ctx.kernel.controls.get(windows[thread]).unwrap();
        assert_eq!(control.text_color, 0x99 + thread as u32);
        assert_eq!(control.background_color, Some([0x123456, 0x654321][thread]));
        assert!(ctx.kernel.gdi.dc(dcs[thread]).is_none());
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), windows[thread]);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_PAINT);
        assert_eq!(
            ctx.cpu.read_reg(ArmReg::Lr).unwrap(),
            0x8000 + thread as u32 * 0x1000
        );
        if thread == 0 {
            assert_eq!(ctx.kernel.gdi.control_color_frames.len(), 1);
            assert!(ctx.kernel.gdi.dc(dcs[1]).is_some());
        }
    }
    assert!(ctx.kernel.gdi.control_color_frames.is_empty());
}

#[test]
fn interleaved_window_destruction_keeps_each_threads_notifications_and_return() {
    let mut cpu = StubCpu::new();
    let mut state = tests::fresh_kernel();
    for thread in 0..2 {
        let hwnd = HWND + thread as u32;
        state.window_classes.insert(hwnd, "Window".into());
        state
            .window_procs
            .insert(hwnd, 0x6000 + thread as u32 * 0x1000);
    }
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut state,
        thunk: &thunk,
    };
    for thread in 0..2 {
        ctx.kernel.current_thread = thread;
        message(&mut ctx, HWND + thread as u32, 101, 102, 103);
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu
            .write_reg(ArmReg::Lr, 0x8000 + thread as u32 * 0x1000)
            .unwrap();
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x6000 + thread as u32 * 0x1000)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), WM_DESTROY);
    }
    for thread in 0..2 {
        ctx.kernel.current_thread = thread;
        ctx.cpu
            .write_reg(ArmReg::Sp, 0x1800 + thread as u32 * 0x1000)
            .unwrap();
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::JumpTo(0x6000 + thread as u32 * 0x1000)
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 0x82);
        ctx.cpu.write_reg(ArmReg::R0, 0).unwrap();
        assert_eq!(
            destroy_window(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            ctx.cpu.read_reg(ArmReg::Lr).unwrap(),
            0x8000 + thread as u32 * 0x1000
        );
        assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), HWND + thread as u32);
        assert_eq!(ctx.cpu.read_reg(ArmReg::R1).unwrap(), 101);
        if thread == 0 {
            assert!(ctx.kernel.window_classes.contains_key(&(HWND + 1)));
            assert_eq!(ctx.kernel.window_destroy_frames.len(), 1);
        }
    }
    assert!(ctx.kernel.window_destroy_frames.is_empty());
}

#[test]
fn list_double_click_notification_carries_the_client_point_and_item_data() {
    let mut cpu = StubCpu::new();
    cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = tests::fresh_kernel();
    let list = kernel.controls.create(
        HWND,
        ControlClass::ListView,
        7,
        String::new(),
        0x50000001,
        20,
        30,
        160,
        100,
    );
    kernel
        .controls
        .get_mut(list)
        .unwrap()
        .list_items
        .push(("Folder".into(), 0x12345678));
    kernel.controls.cursor_position = (31, 43);
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let Some(Some((parent, message, id, pointer))) = control_action_message(
        &mut ctx,
        ControlAction::Notify {
            parent: HWND,
            id: 7,
            hwnd: list,
            code: (-3i32) as u32,
            index: 0,
        },
    ) else {
        panic!("expected WM_NOTIFY");
    };
    assert_eq!((parent, message, id), (HWND, 0x4e, 7));
    assert_eq!(ctx.cpu.read_u32_le(pointer).unwrap(), list);
    assert_eq!(ctx.cpu.read_u32_le(pointer + 8).unwrap(), (-3i32) as u32);
    assert_eq!(ctx.cpu.read_u32_le(pointer + 12).unwrap(), 0);
    assert_eq!(ctx.cpu.read_u32_le(pointer + 32).unwrap(), 11);
    assert_eq!(ctx.cpu.read_u32_le(pointer + 36).unwrap(), 13);
    assert_eq!(ctx.cpu.read_u32_le(pointer + 40).unwrap(), 0x12345678);
}

#[test]
fn control_panel_reserves_pending_input_for_its_parked_applet_call() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    let thunk = tests::dummy_thunk();
    kernel.control_panel = Some(pocket_kernel::device_settings::ControlPanel {
        hwnd: HWND,
        thread: 1,
        thunk: thunk.thunk_va,
        frame: GuestCallFrame {
            args: [0; 4],
            sp: 0,
            lr: 0,
        },
        applet: 0,
        previous_active: 0,
        previous_focus: 0,
        fields: Vec::new(),
        sound_schemes: Vec::new(),
        tab: 0,
        pages: Vec::new(),
        selected_page: 0,
        status: 0,
    });
    let click = InputEvent::PointerDown { x: 60, y: 100 };
    kernel.pending_input.push_back(click);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(take_pending_input(&mut ctx), None);
    assert_eq!(ctx.kernel.pending_input.front(), Some(&click));
    ctx.kernel.current_thread = 1;
    assert_eq!(take_pending_input(&mut ctx), Some(click));
}

#[test]
fn start_tracking_reserves_input_from_other_ui_pumps_and_filtered_peeks() {
    use pocket_kernel::shell_menu::TrackingMenu;
    let mut cpu = StubCpu::new();
    cpu.map_region(0x2000, 0x1000, Prot::READ | Prot::WRITE)
        .unwrap();
    let mut kernel = tests::fresh_kernel();
    kernel.window_threads.insert(HWND, 0);
    let thunk = tests::dummy_thunk();
    kernel.gdi.shell_menus.begin_tracking(
        TrackingMenu {
            thread: 1,
            thunk: thunk.thunk_va,
            frame: GuestCallFrame {
                args: [0; 4],
                sp: 0,
                lr: 0,
            },
            owner: HWND,
            flags: 0,
            point: (0, 455),
            result: None,
            callback: false,
            drawing: Default::default(),
        },
        10,
    );
    let click = InputEvent::PointerDown { x: 60, y: 100 };
    kernel.pending_input.push_back(click);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(take_pending_input(&mut ctx), None);
    assert_eq!(
        message_queue::peek(&mut ctx, 0x2000, 0, 0x200, 0x202, 3).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.pending_input.front(), Some(&click));
    ctx.kernel.current_thread = 1;
    ctx.kernel.gdi.shell_menus.tracking.as_mut().unwrap().thunk += 32;
    assert_eq!(take_pending_input(&mut ctx), None); // nested owner callback
    ctx.kernel.gdi.shell_menus.tracking.as_mut().unwrap().thunk = thunk.thunk_va;
    assert_eq!(take_pending_input(&mut ctx), Some(click));
    assert!(ctx.kernel.pending_input.is_empty());
}

#[test]
fn matching_never_skips_a_newer_frame_on_the_same_thread() {
    let frames = [(0, 10, 100), (1, 20, 200), (0, 30, 300), (1, 40, 400)];
    assert_eq!(callback_frame_index(&frames, 0, 10, 100, |f| *f), None);
    assert_eq!(callback_frame_index(&frames, 0, 30, 300, |f| *f), Some(2));
    assert_eq!(callback_frame_index(&frames, 1, 40, 400, |f| *f), Some(3));
}
#[test]
fn process_version_accepts_modules_and_live_peer_ids_without_inventing_versions() {
    let mut cpu = tests::scanf_cpu();
    let mut kernel = tests::fresh_kernel();
    kernel.image_metadata.process_version = 0x00060001;
    kernel
        .image_metadata
        .versions
        .insert(0x31000000, 0x00050002);
    let (_, child) = kernel.object_handles.new_child().unwrap();
    child.set_process_version(0x00040003).unwrap();
    let thunk = tests::dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    for (id, version) in [
        (0, 0x00060001),
        (1, 0x00060001),
        (PROCESS_INSTANCE_HANDLE, 0x00060001),
        (0x31000000, 0x00050002),
        (child.process_id(), 0x00040003),
    ] {
        ctx.cpu.write_arg(0, id).unwrap();
        assert_eq!(
            image_loader::process_version(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(version)
        );
    }
    child.mark_inactive();
    ctx.cpu.write_arg(0, child.process_id()).unwrap();
    assert_eq!(
        image_loader::process_version(&mut ctx).unwrap(),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(ctx.kernel.recorded_error(0), Some(87));
}

#[test]
fn free_library_and_exit_thread_finishes_checkpointed_detach_before_exit() {
    let mut cpu = tests::scanf_cpu();
    let mut state = tests::fresh_kernel();
    let base = pocket_kernel::MODULE_REGION_BASE;
    cpu.map_region(base, 0x2000, Prot::ALL).unwrap();
    state.heap.retain_resident(base, 0x2000);
    state.publish_module(LoadedModule {
        dependencies: vec![],
        attached: true,
        satellites: vec![],
        resident_regions: vec![(base, 0x2000)],
        handle: base,
        base,
        name: "worker.dll".into(),
        guest_path: String::new(),
        image_size: 0x2000,
        image_entry: base + 0x1000,
        resources: vec![],
        refcount: 1,
    });
    state.threads.push(pocket_kernel::GuestThread::new(
        0x11000, 0, 0x61000000, 0x40000, 0xf000fe00, 0x12000, 0xdead7c00, [0; 17],
    ));
    state.current_thread = 1;
    let thunk = tests::thunk_at(0x70000900);
    cpu.write_reg(ArmReg::R0, base).unwrap();
    cpu.write_reg(ArmReg::R1, 37).unwrap();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut state,
        thunk: &thunk,
    };
    assert_eq!(
        free_library_and_exit_thread(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(base + 0x1000)
    );
    assert_eq!(ctx.kernel.module_attach_frames.len(), 1);
    let saved = ctx.kernel.capture_snapshot().unwrap();
    let mut restored = tests::fresh_kernel();
    saved.restore(&mut restored).unwrap();
    ctx.kernel = &mut restored;
    ctx.cpu.write_reg(ArmReg::R0, 0).unwrap(); // DllMain's result is ignored on detach.
    assert_eq!(
        free_library_and_exit_thread(&mut ctx).unwrap(),
        DispatchOutcome::JumpTo(0xf000fe00)
    );
    assert_eq!(ctx.cpu.read_reg(ArmReg::R0).unwrap(), 37);
    assert!(ctx.kernel.loaded_modules().is_empty());
    assert!(ctx.kernel.module_attach_frames.is_empty());
    assert!(ctx.cpu.read_mem(base, 1).is_err());
}
