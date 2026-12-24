use super::tests::{dummy_thunk, fresh_kernel, scanf_cpu};
use super::*;
use pocket_cpu::Cpu;
use pocket_kernel::controls::DialogPanel;
#[test]
fn dialog_init_return_reports_the_same_client_size_as_get_client_rect() {
    for (width, height, y, caption_height, border, expected_top, expected_height) in [
        (240, 294, 0, Some(26), false, 26, 268),
        (320, 214, 0, Some(26), false, 26, 188),
        (480, 614, 0, Some(26), false, 26, 588),
        // Some(height) is the absolute bottom of the shell navigation strip:
        // the top border is inside it, so only the bottom border is additional.
        (160, 100, 0, Some(14), true, 14, 85),
        (160, 100, 5, Some(26), true, 26, 78),
        (160, 100, 30, Some(26), true, 31, 98),
        (160, 100, 0, Some(0), true, 1, 98),
        // An ordinary popup caption is relative to the inside of its border.
        (160, 100, 0, None, true, 15, 84),
    ] {
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let hwnd = FAKE_DIALOG_HWND;
        kernel.controls.add_panel(DialogPanel {
            hwnd,
            x: 0,
            y,
            w: width,
            h: height,
            visible: true,
            border,
            caption: Some(String::new()),
            caption_height,
            caption_command: Some(1),
            caption_help: false,
            ok_pressed: false,
        });
        assert_eq!(
            kernel.controls.panel(hwnd).unwrap().client_origin().1,
            expected_top
        );
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        kernel.dialog_callbacks.frame = Some(GuestCallFrame {
            args: [0; 4],
            lr: 0x4000,
            sp,
        });
        kernel.dialog_callbacks.hwnd = hwnd;
        cpu.write_reg(ArmReg::R0, 1).unwrap();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        assert_eq!(
            create_dialog_indirect_param_w(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(hwnd)
        );
        let size = ctx
            .kernel
            .posted_messages
            .iter()
            .find(|m| m.0 == hwnd && m.1 == WM_SIZE)
            .unwrap()
            .3;
        ctx.cpu.write_reg(ArmReg::R0, hwnd).unwrap();
        ctx.cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
        get_client_rect(&mut ctx).unwrap();
        assert_eq!(size & 0xffff, ctx.cpu.read_u32_le(0x1808).unwrap());
        assert_eq!(size >> 16, ctx.cpu.read_u32_le(0x180c).unwrap());
        assert_eq!(size >> 16, expected_height);
    }
}

#[test]
fn invalidated_paint_survives_peek_modes_until_validation_without_starving_input() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    kernel.window_procs.insert(FAKE_HWND, 0x4000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    kernel.synthetic_message_budget = 0;
    kernel.fb_mapped = true;
    kernel.controls.direct_surface_hwnd = FAKE_HWND;
    queue_window_paint(&mut kernel, FAKE_HWND);
    let initial = kernel.framebuffer.frame_counter;
    for mode in [0, 0, 1, 1] {
        assert_eq!(
            crate::bluetooth::tests::call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "PeekMessageW",
                &[0x2000, 0, 0, 0, mode]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_u32_le(0x2004).unwrap(), WM_PAINT);
    }
    kernel
        .pending_input
        .push_back(InputEvent::PointerDown { x: 40, y: 50 });
    crate::bluetooth::tests::call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "PeekMessageW",
        &[0x2000, 0, 0, 0, 1],
    );
    assert_eq!(cpu.read_u32_le(0x2004).unwrap(), WM_LBUTTONDOWN);
    // A filtered input-only poll never mistakes a pending paint for input.
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "PeekMessageW",
            &[0x2000, 0, 0x200, 0x209, 3]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(kernel.framebuffer.frame_counter, initial);
    crate::bluetooth::tests::call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "ValidateRect",
        &[FAKE_HWND, 0],
    );
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "PeekMessageW",
            &[0x2000, 0, 0, 0, 3]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn begin_paint_consumes_update_region_but_not_a_real_posted_paint() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    kernel.window_procs.insert(FAKE_HWND, 0x4000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    queue_window_paint(&mut kernel, FAKE_HWND);
    assert!(enqueue_window_message(
        &mut kernel,
        FAKE_HWND,
        WM_PAINT,
        7,
        8
    ));
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "GetUpdateRect",
            &[FAKE_HWND, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(1)
    );
    crate::bluetooth::tests::call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "BeginPaint",
        &[FAKE_HWND, 0x2100],
    );
    assert!(kernel
        .posted_messages
        .contains(&(FAKE_HWND, WM_PAINT, 7, 8)));
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "GetUpdateRect",
            &[FAKE_HWND, 0x2000, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
    assert_eq!(cpu.read_mem(0x2000, 16).unwrap(), [0; 16]);
}

#[test]
fn update_rectangle_queries_and_partial_validation_share_real_region_geometry() {
    let (mut cpu, mut kernel, mut dispatcher) = crate::bluetooth::tests::setup();
    kernel.window_procs.insert(FAKE_HWND, 0x4000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    let write = |cpu: &mut dyn Cpu, at, rect: [i32; 4]| {
        cpu.write_mem(
            at,
            &rect
                .into_iter()
                .flat_map(i32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    };
    write(&mut cpu, 0x2000, [-5, -5, 20, 30]);
    for _ in 0..3 {
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "InvalidateRect",
            &[FAKE_HWND, 0x2000, 0],
        );
    }
    assert_eq!(
        kernel.gdi.pending_window_updates[&FAKE_HWND],
        vec![[0, 0, 20, 30]]
    );
    write(&mut cpu, 0x2000, [0, 0, 10, 30]);
    crate::bluetooth::tests::call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "ValidateRect",
        &[FAKE_HWND, 0x2000],
    );
    crate::bluetooth::tests::call(
        &mut cpu,
        &mut kernel,
        &mut dispatcher,
        "coredll.dll",
        "GetUpdateRect",
        &[FAKE_HWND, 0x2100, 0],
    );
    assert_eq!(
        cpu.read_mem(0x2100, 16).unwrap(),
        [10i32, 0, 20, 30]
            .into_iter()
            .flat_map(i32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        crate::bluetooth::tests::call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "ValidateRect",
            &[0, 0]
        ),
        DispatchOutcome::ReturnedR0(0)
    );
}

#[test]
fn internal_paint_is_one_shot_and_does_not_create_an_update_region() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let thunk = dummy_thunk();
    kernel.window_procs.insert(FAKE_HWND, 0x4000);
    kernel.window_visibility.insert(FAKE_HWND, true);
    queue_generated_paint(&mut kernel, FAKE_HWND, false);
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        take_posted_message(&mut ctx),
        Some((FAKE_HWND, WM_PAINT, 0, 0))
    );
    assert_eq!(take_posted_message(&mut ctx), None);
    assert_eq!(invalidated_window_paint(&mut ctx, 0, 0, 0), None);
}

#[test]
fn hiding_a_window_cancels_generated_child_paints_but_keeps_explicit_posts() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    let (parent, child) = (0xdead1200, 0xdead1201);
    for hwnd in [parent, child] {
        kernel.window_procs.insert(hwnd, 0x4000);
        kernel.window_visibility.insert(hwnd, true);
        kernel.window_styles.insert(hwnd, (0x50000000, 0));
    }
    kernel.window_parents.insert(child, parent);
    queue_window_paint(&mut kernel, child);
    assert!(kernel.posted_messages.contains(&(child, WM_PAINT, 0, 0)));
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    ctx.cpu.write_reg(ArmReg::R0, parent).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    show_window(&mut ctx).unwrap();
    assert!(!ctx
        .kernel
        .posted_messages
        .contains(&(child, WM_PAINT, 0, 0)));
    ctx.kernel.window_visibility.insert(parent, true);
    queue_window_paint(ctx.kernel, child);
    assert!(enqueue_window_message(ctx.kernel, child, WM_PAINT, 0, 0));
    show_window(&mut ctx).unwrap();
    assert!(ctx
        .kernel
        .posted_messages
        .contains(&(child, WM_PAINT, 0, 0)));
    assert!(!ctx.kernel.gdi.generated_window_paints.contains(&child));
}

#[test]
fn moved_primary_window_uses_local_dc_coordinates_and_real_client_size() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.framebuffer = pocket_kernel::framebuffer::deferred::DeferredFramebuffer::new(
        pocket_kernel::Framebuffer::new(240, 320),
    )
    .unwrap();
    kernel.window_rects.insert(FAKE_HWND, (0, 0, 240, 320));
    kernel.window_visibility.insert(FAKE_HWND, true);
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    let retained = window_dc(&mut ctx, FAKE_HWND);
    assert_ne!(retained, GDI_SCREEN_DC);
    // Cache the DC before the application moves its fullscreen window.
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0).unwrap();
    ctx.cpu.write_reg(ArmReg::R2, 26).unwrap();
    ctx.cpu.write_reg(ArmReg::R3, 240).unwrap();
    let sp = ctx.cpu.read_reg(ArmReg::Sp).unwrap();
    ctx.cpu.write_mem(sp, &268u32.to_le_bytes()).unwrap();
    ctx.cpu.write_mem(sp + 4, &1u32.to_le_bytes()).unwrap();
    move_window(&mut ctx).unwrap();
    assert_eq!(ctx.kernel.window_client_origin(FAKE_HWND), Some((0, 26)));
    let backing = ctx
        .kernel
        .gdi
        .dc(retained)
        .unwrap()
        .selected_bitmap
        .unwrap();
    assert_eq!(ctx.kernel.gdi.bitmap(backing).unwrap().height, 268);
    ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND).unwrap();
    ctx.cpu.write_reg(ArmReg::R1, 0x1800).unwrap();
    get_client_rect(&mut ctx).unwrap();
    assert_eq!(ctx.cpu.read_u32_le(0x180c).unwrap(), 268);
    let dc = retained;
    assert_eq!(window_dc(&mut ctx, FAKE_HWND), retained);
    let bitmap = ctx.kernel.gdi.dc(dc).unwrap().selected_bitmap.unwrap();
    pocket_kernel::gdi::Surface::Bitmap(ctx.kernel.gdi.bitmap_mut(bitmap).unwrap())
        .fill_rect(0, 0, 240, 268, 0xf800);
    ctx.kernel.present_window_surfaces();
    let offset = (26 * 240) * 2;
    assert_eq!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[offset..offset + 2],
        &0xf800u16.to_le_bytes()
    );
    assert_ne!(
        &ctx.kernel.framebuffer.cpu().unwrap().pixels[..2],
        &0xf800u16.to_le_bytes()
    );
    let (_, msg, _, lp) =
        addressed_input(ctx.kernel, InputEvent::PointerDown { x: 12, y: 40 }).unwrap();
    assert_eq!(msg, WM_LBUTTONDOWN);
    assert_eq!(lp, 12 | (14 << 16));
    ctx.kernel.window_rects.insert(FAKE_HWND, (0, 0, 240, 320));
    assert_eq!(window_dc(&mut ctx, FAKE_HWND), dc);
    assert_eq!(ctx.kernel.gdi.bitmap(bitmap).unwrap().height, 320);
}
#[test]
fn pocket_pc_taskbar_owns_touches_and_forwards_when_start_icon_is_hidden() {
    let mut cpu = scanf_cpu();
    let mut kernel = fresh_kernel();
    kernel.gapi_action_key = pocket_kernel::gapi::VK_RETURN;
    let thunk = dummy_thunk();
    let mut ctx = CallCtx {
        cpu: &mut cpu,
        kernel: &mut kernel,
        thunk: &thunk,
    };
    assert_eq!(
        controls_take_input(&mut ctx, InputEvent::PointerDown { x: 5, y: 10 }),
        Some(None)
    );
    assert_eq!(
        controls_take_input(&mut ctx, InputEvent::PointerMove { x: 5, y: 90 }),
        Some(None)
    );
    assert_eq!(
        controls_take_input(&mut ctx, InputEvent::PointerUp { x: 5, y: 90 }),
        Some(None)
    );
    ctx.kernel.gdi.shell_menus.start_icon_hidden = true;
    assert_eq!(
        controls_take_input(&mut ctx, InputEvent::PointerDown { x: 5, y: 10 }),
        None
    );
}
