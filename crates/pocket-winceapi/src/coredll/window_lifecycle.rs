//! Window classes, lifecycle, geometry and default window procedures.

use super::*;

/// Legacy single-window compatibility paths recognize these address families.
/// This is a namespace check, not dynamic object liveness. Use `window_exists`
/// to validate native/control HWNDs against their actual registration.
pub(super) fn is_legacy_hwnd_namespace(hwnd: u32) -> bool {
    hwnd == FAKE_HWND
        || hwnd == FAKE_DIALOG_HWND
        || hwnd == FAKE_MODAL_HWND
        || hwnd == FAKE_DESKTOP_HWND
        || hwnd == FAKE_STATUSBAR_HWND
        || (0xDEAD_1000..0xDEAD_2000).contains(&hwnd)
        || Controls::is_child_hwnd(hwnd)
}

// ---------- window / message ----------
pub(crate) fn register_class_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut fields = [0; 10];
    for (index, value) in fields.iter_mut().enumerate() {
        *value = ctx
            .cpu
            .read_u32_le(pointer.wrapping_add(index as u32 * 4))
            .unwrap_or(0);
    }
    Ok(DispatchOutcome::ReturnedR0(register_window_class(
        ctx,
        fields,
        Some(pointer),
    )?))
}

/// Typed class registration shared by the WinCE ABI and MFC-generated classes.
/// The optional source address retains native-control prototype ownership.
pub(crate) fn register_window_class(
    ctx: &mut CallCtx<'_>,
    fields: [u32; 10],
    prototype: Option<u32>,
) -> Result<u32, KernelError> {
    let hbr = fields[7];
    ctx.kernel.window_background = class_background_color(ctx, hbr);
    ctx.kernel.window_background_erase_pending = ctx.kernel.window_background.is_some()
        || matches!(
            ctx.kernel.gdi.get(hbr),
            Some(pocket_kernel::gdi::GdiObject::PatternBrush(_))
        );
    let procedure = fields[1];
    if procedure == 0 {
        return Ok(0);
    }
    ctx.kernel.wnd_proc = procedure;
    let mut atom = 0;
    if fields[9] != 0 {
        if let Ok(chars) = read_wstr(ctx, fields[9], 128) {
            let name = String::from_utf16_lossy(&chars)
                .trim_end_matches('\0')
                .to_string();
            // A readable, explicitly empty class name is still a registration.
            // Keep it distinct from a missing pointer or an unknown class.
            if let Some(address) = prototype {
                if let Some(kind) = ctx
                    .kernel
                    .control_class_prototypes
                    .remove(&(ctx.kernel.current_thread, address))
                {
                    ctx.kernel.window_class_controls.insert(name.clone(), kind);
                }
            }
            for (field, index) in [-26, -24, -20, -18, -16, -14, -12, -10, -8]
                .into_iter()
                .enumerate()
            {
                let value = if index == -16 && fields[field] == 0 {
                    FAKE_MODULE_HANDLE
                } else {
                    fields[field]
                };
                ctx.kernel
                    .gdi
                    .class_values
                    .insert((name.to_lowercase(), index), value);
            }
            let key = (name.to_lowercase(), -32);
            atom = ctx.kernel.gdi.class_values.get(&key).copied().unwrap_or(0);
            if atom == 0 {
                atom = (1..0xc000)
                    .find(|candidate| {
                        !ctx.kernel
                            .gdi
                            .class_values
                            .iter()
                            .any(|((_, index), value)| *index == -32 && value == candidate)
                    })
                    .unwrap_or(0);
                if atom == 0 {
                    set_thread_error(ctx, 8);
                    return Ok(0);
                }
                ctx.kernel.gdi.class_values.insert(key, atom);
            }
            ctx.kernel.window_class_procs.insert(name, procedure);
        }
    }
    log::info!(
        "RegisterClassW captured WndProc=0x{procedure:08x} (hbrBackground=0x{hbr:08x} -> {:?})",
        ctx.kernel.window_background
    );
    Ok(atom)
}

pub(super) fn registered_class_atom_name(kernel: &KernelState, atom: u32) -> Option<String> {
    let name = kernel
        .gdi
        .class_values
        .iter()
        .find_map(|((name, index), value)| (*index == -32 && *value == atom).then_some(name))?;
    kernel
        .window_class_procs
        .keys()
        .find(|key| key.eq_ignore_ascii_case(name))
        .cloned()
}

/// CE ignores hInstance. Names and atoms identify process-owned classes;
/// live windows and system classes prevent removal.
pub(super) fn unregister_class_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    let name = if id != 0 && id <= 0xffff {
        registered_class_atom_name(ctx.kernel, id)
    } else if id != 0 {
        Some(String::from_utf16_lossy(&read_wstr(ctx, id, 128)?))
    } else {
        None
    };
    let registered = name.and_then(|name| {
        ctx.kernel
            .window_class_procs
            .keys()
            .find(|key| key.eq_ignore_ascii_case(&name))
            .cloned()
    });
    let Some(name) = registered else {
        set_thread_error(ctx, 1411);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if ctx
        .kernel
        .window_classes
        .values()
        .any(|class| class.eq_ignore_ascii_case(&name))
    {
        set_thread_error(ctx, 1412);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let proc = ctx.kernel.window_class_procs.remove(&name).unwrap();
    ctx.kernel
        .window_class_controls
        .retain(|key, _| !key.eq_ignore_ascii_case(&name));
    ctx.kernel
        .gdi
        .class_values
        .retain(|(key, _), _| !key.eq_ignore_ascii_case(&name));
    if ctx.kernel.wnd_proc == proc && !ctx.kernel.window_class_procs.values().any(|p| *p == proc) {
        ctx.kernel.wnd_proc = 0;
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Keep the historical primary HWND, but give each additional app-defined
/// window its own identity. CoPilot creates several instances of the same
/// class; aliasing every instance to FAKE_HWND corrupts its per-window state.
pub(super) fn next_top_level_hwnd(
    existing: &std::collections::HashMap<u32, String>,
    parents: &std::collections::HashMap<u32, u32>,
    owner: u32,
    classic: bool,
) -> Option<u32> {
    // MFC may pass its not-yet-registered frame as a dialog owner. Reusing
    // that HWND for another dialog makes the two windows own each other
    // (SimCity loops in GetParent forever after registration).
    let free = |hwnd: &u32| {
        !existing.contains_key(hwnd) && *hwnd != owner && !parents.values().any(|p| p == hwnd)
    };
    if free(&FAKE_HWND) {
        return Some(FAKE_HWND);
    }
    if classic {
        CLASSIC_HWND_RANGE.step_by(2).find(free)
    } else {
        (0xDEAD_1000..0xDEAD_2000).find(free)
    }
}

/// Enter a synchronous window procedure callback, suspending any WM_CREATE
/// already active on the guest stack. Windows CE calls the nested WndProc
/// synchronously too: skipping it leaves child window objects uninitialized.
pub(super) fn begin_window_callback(
    kernel: &mut KernelState,
    frame: GuestCallFrame,
    stage: CreateStage,
    hwnd: u32,
) {
    if let Some(parent) = kernel.create_frame.take() {
        kernel
            .create_frame_stack
            .push((parent, kernel.create_stage, kernel.create_frame_hwnd));
    }
    kernel.create_frame = Some(pocket_kernel::WindowCallbackFrame {
        frame,
        thread: kernel.current_thread,
    });
    kernel.create_stage = stage;
    kernel.create_frame_hwnd = hwnd;
}

/// A CREATESTRUCT lives through the entire synchronous creation callback chain.
/// Its explicit callback owner survives nested calls and normal snapshot records.
pub(crate) fn release_window_create_scratch(kernel: &mut KernelState) {
    if let Some(frame) = kernel.create_frame {
        let key = (frame.thread, frame.sp, kernel.create_frame_hwnd);
        if let Some(buffer) = kernel.window_create_scratch.remove(&key) {
            kernel.heap.free(buffer);
        }
    }
}

/// Restore the suspended parent callback (if any) after the nested callback
/// has returned; do not lose its saved registers or the HWND it must return.
pub(super) fn finish_window_callback(kernel: &mut KernelState) {
    release_window_create_scratch(kernel);
    if let Some((parent, stage, hwnd)) = kernel.create_frame_stack.pop() {
        kernel.create_frame = Some(parent);
        kernel.create_stage = stage;
        kernel.create_frame_hwnd = hwnd;
    } else {
        kernel.create_frame = None;
        kernel.create_stage = CreateStage::Idle;
        kernel.create_frame_hwnd = 0;
    }
}

/// Sleep can switch threads while a synchronous callback remains suspended.
/// Select this thread's continuation before interpreting its SP as a return.
pub(super) fn select_window_callback_thread(kernel: &mut KernelState) {
    if kernel
        .create_frame
        .is_some_and(|f| f.thread == kernel.current_thread)
    {
        return;
    }
    if let Some(index) = kernel
        .create_frame_stack
        .iter()
        .rposition(|(f, _, _)| f.thread == kernel.current_thread)
    {
        let selected = kernel.create_frame_stack.remove(index);
        if let Some(other) = kernel.create_frame.replace(selected.0) {
            kernel
                .create_frame_stack
                .push((other, kernel.create_stage, kernel.create_frame_hwnd));
        }
        kernel.create_stage = selected.1;
        kernel.create_frame_hwnd = selected.2;
    }
}

/// Resolve the CW_USEDEFAULT sentinel before geometry reaches CREATESTRUCT,
/// WM_SIZE, GetWindowRect or a rendering surface. Ordinary coordinates survive.
pub(super) fn initial_window_rect(
    style: u32,
    mut rect: (i32, i32, i32, i32),
    screen: (u32, u32),
    work_top: i32,
) -> (i32, i32, i32, i32) {
    let overlapped = style & 0xc000_0000 == 0;
    if rect.0 == i32::MIN {
        rect.0 = 0;
        rect.1 = if overlapped {
            work_top.min(screen.1 as i32)
        } else {
            0
        };
    }
    if rect.2 == i32::MIN {
        if overlapped {
            rect.2 = (screen.0 as i32).saturating_sub(rect.0).max(0);
            rect.3 = (screen.1 as i32).saturating_sub(rect.1).max(0);
        } else {
            rect.2 = 0;
            rect.3 = 0;
        }
    }
    rect
}

pub(super) fn create_window_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    select_window_callback_thread(ctx.kernel);
    if callback_frame_index(
        &ctx.kernel.window_destroy_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
        |f| (f.thread, f.thunk, f.frame.sp),
    )
    .is_some()
    {
        return abort_window_creation(ctx);
    }
    if let Some(outcome) = resume_window_creation(ctx)? {
        return Ok(outcome);
    }
    let class_arg = ctx.arg_u32(1)?;
    let class_name = match class_arg {
        0 => None,
        1..=0xffff => registered_class_atom_name(ctx.kernel, class_arg).or_else(|| {
            read_wstr(ctx, class_arg, 128)
                .ok()
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf16_lossy(&s))
        }),
        _ => read_wstr(ctx, class_arg, 128)
            .ok()
            .map(|s| String::from_utf16_lossy(&s)),
    };
    let class_info = class_name
        .as_deref()
        .and_then(|name| window_class_info(ctx.kernel, name));
    let class_name = class_name.unwrap_or_default();
    if class_arg != 0 && class_info.is_none() {
        // A missing class has no window procedure. Native MSHTML requests
        // an optional tooltip window and handles a null HWND.
        set_thread_error(ctx, 1407); // ERROR_CANNOT_FIND_WND_CLASS
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let requested_style = ctx.arg_u32(3)?;
    if requested_style & 0x4000_0000 == 0
        && pocket_kernel::windowing::is_shell_desktop_class(&class_name)
        && !ctx.kernel.window_aux.classic.enabled
    {
        // A native desktop owns classic window surfaces and controls on any CE device.
        ctx.kernel.set_classic_windows(true);
    }
    let style = if ctx.kernel.window_aux.classic.enabled {
        pocket_kernel::windowing::classic_style(requested_style)
    } else {
        requested_style
    };
    let rect = initial_window_rect(
        style,
        (
            ctx.arg_u32(4)? as i32,
            ctx.arg_u32(5)? as i32,
            ctx.arg_u32(6)? as i32,
            ctx.arg_u32(7)? as i32,
        ),
        screen_dims(ctx),
        if ctx.kernel.pocket_pc_taskbar_visible() {
            pocket_kernel::shell_menu::HEIGHT
        } else {
            0
        },
    );
    // A built-in control class: on a device the window procedure lives
    // inside coredll, not in the application. Hand back a handle of its
    // own and let `controls` own the pixels — crucially *without*
    // touching `window_procs`, `pending_create` or `pending_startup`,
    // because routing a child onto the parent's `WndProc` made every
    // child re-enter the parent's WM_CREATE, which creates the children,
    // and CERF BlankApp looped there forever.
    if let Some(class) = ControlClass::from_class_name(&class_name) {
        let window_name = ctx.arg_u32(2)?;
        let text = if window_name != 0 {
            String::from_utf16_lossy(&read_wstr(ctx, window_name, 256).unwrap_or_default())
                .trim_end_matches('\0')
                .to_string()
        } else {
            String::new()
        };
        let style = ctx.arg_u32(3)?;
        let x = rect.0;
        let y = rect.1;
        let cx = rect.2;
        let cy = rect.3;
        let parent = ctx.arg_u32(8)?;
        // For a child window `hMenu` is the control id — what
        // `GetDlgItem` looks up and what the parent matches in
        // `LOWORD(wParam)` of `WM_COMMAND`.
        let id = ctx.arg_u32(9)?;
        let parent = if parent != 0 { parent } else { FAKE_HWND };
        let hwnd = ctx
            .kernel
            .controls
            .create(parent, class, id, text.clone(), style, x, y, cx, cy);
        ctx.kernel
            .window_threads
            .insert(hwnd, ctx.kernel.current_thread);
        ctx.kernel.window_input_contexts.remove(&hwnd);
        updown::initialize(ctx, hwnd);
        log::debug!(
            "CreateWindowExW(class={class_name:?}, id={id}, text={text:?}) -> child hwnd=0x{hwnd:08x}"
        );
        return Ok(DispatchOutcome::ReturnedR0(hwnd));
    }
    let owner = ctx.arg_u32(8)?;
    let hwnd = if let Some(kind) = class_info.and_then(|(_, control)| control) {
        // A copied BUTTON/STATIC class keeps its OS control behavior while
        // still running the registered native subclass procedure below.
        let text_ptr = ctx.arg_u32(2)?;
        let text = if text_ptr == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&read_wstr(ctx, text_ptr, 1024)?)
        };
        let style = ctx.arg_u32(3)?;
        let x = rect.0;
        let y = rect.1;
        let w = rect.2;
        let h = rect.3;
        let parent = ctx.arg_u32(8)?;
        let id = ctx.arg_u32(9)?;
        let hwnd = ctx
            .kernel
            .controls
            .create(parent, kind, id, text, style, x, y, w, h);
        if kind == ControlClass::Toolbar {
            ctx.kernel
                .controls
                .get_mut(hwnd)
                .unwrap()
                .toolbar
                .native_paint = true;
        }
        hwnd
    } else {
        let Some(hwnd) = next_top_level_hwnd(
            &ctx.kernel.window_classes,
            &ctx.kernel.window_parents,
            owner,
            ctx.kernel.window_aux.classic.enabled,
        ) else {
            log::warn!("CreateWindowExW: exhausted synthetic HWND space");
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        hwnd
    };
    let ex_style = ctx.arg_u32(0)?;
    let parent = ctx.arg_u32(8)?;
    publish_created_window(ctx, hwnd, &class_name, style, ex_style, parent, rect)?;
    let wnd_proc = class_info.map_or(ctx.kernel.wnd_proc, |(procedure, _)| procedure);
    if wnd_proc != 0 && hwnd == FAKE_HWND {
        ctx.kernel.wnd_proc = wnd_proc;
    }
    // GWL_USERDATA belongs to the application. Windows initializes it to
    // zero; allocating a non-zero synthetic value here makes games that
    // install their object during WM_CREATE treat a zeroed buffer as an
    // already-live vtable and dereference address 0x00000004.
    if hwnd == FAKE_HWND {
        ctx.kernel.window_user_data = 0;
    }
    ctx.kernel.window_userdata.remove(&hwnd);
    ctx.kernel.window_procs.insert(hwnd, wnd_proc);
    ctx.kernel.publish_broadcast_window(hwnd);
    ctx.kernel.window_classes.insert(hwnd, class_name.clone());
    let title_ptr = ctx.arg_u32(2)?;
    let title = if title_ptr == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, title_ptr, 256)?)
            .trim_end_matches('\0')
            .to_owned()
    };
    log::debug!("CreateWindowExW caption hwnd=0x{hwnd:08x}: {title:?}");
    ctx.kernel.window_titles.insert(hwnd, title);
    if hwnd != FAKE_HWND
        && style & 0x5000_0000 == 0x1000_0000
        && ctx
            .kernel
            .gdi
            .class_values
            .get(&(class_name.to_ascii_lowercase(), -10))
            .is_some_and(|&brush| brush != 0)
    {
        let dc = window_dc(ctx, hwnd);
        if dc != GDI_SCREEN_DC {
            erase_child_background(ctx, hwnd, dc)?;
        }
    }
    let create_struct = allocate_create_struct(ctx, hwnd, class_arg, parent, style, rect)?;
    log::debug!(
        "CreateWindowExW(class={class_name:?}) -> hwnd=0x{hwnd:08x}, wndproc=0x{wnd_proc:08x}"
    );
    dispatch_window_creation(ctx, hwnd, wnd_proc, create_struct)
}

fn dispatch_window_creation(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    wnd_proc: u32,
    create_struct: u32,
) -> Result<DispatchOutcome, KernelError> {
    if wnd_proc != 0 && create_struct != 0 {
        let initial_proc = crate::mfc::initial_window_callback(ctx, hwnd)?.unwrap_or(wnd_proc);
        // Real Windows dispatches WM_CREATE from inside CreateWindowExW, and
        // titles that run window-init code straight afterwards depend on it:
        // Solitaire caches its window context in a global on WM_CREATE and
        // asserts if its post-create init reads that global back unset. So
        // detour into the WndProc now and land back in this thunk when it
        // returns; `pending_create` stays unset so the pump can't repeat it.
        let frame = GuestCallFrame::capture(ctx.cpu)?;
        // WndProc's four arguments all travel in registers, so the guest
        // stack needs no adjustment here.
        prepare_window_callback(
            ctx.cpu,
            ctx.thunk.thunk_va,
            [hwnd, WM_CREATE, 0, create_struct],
        )?;
        let key = (ctx.kernel.current_thread, frame.sp, hwnd);
        ctx.kernel.window_create_scratch.insert(key, create_struct);
        begin_window_callback(ctx.kernel, frame, CreateStage::Create, hwnd);
        if hwnd == FAKE_HWND {
            ctx.kernel.synthetic_create_sent = true;
        }
        log::debug!("WM_CREATE -> WndProc(0x{wnd_proc:08x}) from CreateWindowExW");
        return Ok(DispatchOutcome::JumpTo(initial_proc));
    }
    if create_struct != 0 {
        if hwnd == FAKE_HWND {
            ctx.kernel.pending_create = Some((hwnd, create_struct));
        } else {
            ctx.kernel.heap.free(create_struct);
        }
    }
    activate_visible_created_window(ctx.kernel, hwnd);
    Ok(DispatchOutcome::ReturnedR0(hwnd))
}

fn abort_window_creation(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    destroy_window(ctx).map(|o| match o {
        DispatchOutcome::ReturnedR0(_) => DispatchOutcome::ReturnedR0(0),
        o => o,
    })
}

fn resume_window_creation(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    // Must be the first thing we do: the thunk re-fires this whole handler
    // when the hijacked `WndProc` returns, and by then R0..R3 hold the
    // callback's result rather than the original arguments.
    if matches!(
        ctx.kernel.create_stage,
        CreateStage::Create | CreateStage::Size | CreateStage::InitialCreate
    ) {
        if let Some(frame) = ctx.kernel.create_frame {
            // A nested CreateWindowExW runs with a *lower* guest SP.
            // Only an SP back at the current frame's saved value means
            // its own WndProc has returned.
            if frame.thread == ctx.kernel.current_thread
                && ctx.cpu.read_reg(ArmReg::Sp)? >= frame.sp
            {
                if matches!(
                    ctx.kernel.create_stage,
                    CreateStage::Size | CreateStage::InitialCreate
                ) {
                    let hwnd = ctx.kernel.create_frame_hwnd;
                    if hwnd == FAKE_HWND
                        && ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
                        && window_is_visible(ctx.kernel, hwnd)
                    {
                        // With CW_USEDEFAULT for X, WS_VISIBLE requests an implicit
                        // show during creation. Complete its focus notification before
                        // the caller starts its clock. The normalized window rect has
                        // lost the sentinel, so use the original fifth argument (X).
                        // Explicitly positioned windows may still lack their game state.
                        const CW_USEDEFAULT: u32 = 0x8000_0000;
                        let defer_focus = defer_initial_focus(ctx.kernel, hwnd)
                            && !matches!(ctx.cpu.read_u32_le(frame.sp), Ok(CW_USEDEFAULT));
                        if let Some(index) = ctx.kernel.pending_startup.iter().position(|m| {
                            m.0 == WM_SHOWWINDOW || (!defer_focus && m.0 == WM_SETFOCUS)
                        }) {
                            if let Some(proc) = ctx
                                .kernel
                                .window_procs
                                .get(&hwnd)
                                .copied()
                                .filter(|p| *p != 0)
                            {
                                let (message, wp, lp) =
                                    ctx.kernel.pending_startup.remove(index).unwrap();
                                ctx.kernel.create_stage = CreateStage::InitialCreate;
                                ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
                                prepare_window_callback(
                                    ctx.cpu,
                                    ctx.thunk.thunk_va,
                                    [hwnd, message, wp, lp],
                                )?;
                                return Ok(Some(DispatchOutcome::JumpTo(proc)));
                            }
                        }
                    }
                    frame.restore_preserving_r0(ctx.cpu)?;
                    finish_window_callback(ctx.kernel);
                    activate_visible_created_window(ctx.kernel, hwnd);
                    queue_window_paint(ctx.kernel, hwnd);
                    return Ok(Some(DispatchOutcome::ReturnedR0(hwnd)));
                }
                let result = ctx.cpu.read_reg(ArmReg::R0)?;
                if result as i32 == -1 {
                    log::warn!(
                        "WndProc returned -1 from WM_CREATE; the guest wanted creation to fail"
                    );
                }
                frame.restore_preserving_r0(ctx.cpu)?;
                let hwnd = ctx.kernel.create_frame_hwnd;
                if result as i32 != -1 && ctx.kernel.window_visibility.get(&hwnd) == Some(&true) {
                    if let (Some(rect), Some(proc)) = (
                        ctx.kernel.window_rects.get(&hwnd).copied(),
                        ctx.kernel
                            .window_procs
                            .get(&hwnd)
                            .copied()
                            .filter(|p| *p != 0),
                    ) {
                        ctx.kernel.create_stage = CreateStage::Size;
                        if hwnd == FAKE_HWND {
                            ctx.kernel.pending_startup.retain(|m| m.0 != WM_SIZE);
                        }
                        ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
                        ctx.cpu.write_reg(ArmReg::R1, WM_SIZE)?;
                        ctx.cpu.write_reg(ArmReg::R2, 0)?;
                        ctx.cpu.write_reg(
                            ArmReg::R3,
                            (rect.2.max(0) as u32 & 65535) | ((rect.3.max(0) as u32 & 65535) << 16),
                        )?;
                        ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
                        return Ok(Some(DispatchOutcome::JumpTo(proc)));
                    }
                }
                finish_window_callback(ctx.kernel);
                if result as i32 == -1 {
                    ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
                    return abort_window_creation(ctx).map(Some);
                }
                activate_visible_created_window(ctx.kernel, hwnd);
                // Visible windows need their first paint even when the app
                // never calls ShowWindow again after WS_VISIBLE creation.
                queue_window_paint(ctx.kernel, hwnd);
                return Ok(Some(DispatchOutcome::ReturnedR0(hwnd)));
            }
        }
    }
    Ok(None)
}

fn resume_window_show(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    // Must come first: the thunk re-fires this whole handler when the
    // hijacked `WndProc` returns.
    if matches!(
        ctx.kernel.create_stage,
        CreateStage::Size | CreateStage::InitialFocus
    ) {
        if let Some(frame) = ctx.kernel.create_frame {
            // A nested `ShowWindow` from inside the WM_SIZE handler runs on a
            // deeper stack; only SP back at its saved value is a real return.
            if frame.thread == ctx.kernel.current_thread
                && ctx.cpu.read_reg(ArmReg::Sp)? >= frame.sp
            {
                // Preserve synchronous focus for popups and the first reveal
                // of a hidden window.
                // COD2 saves its audio level on focus loss and restores it on
                // focus gain: a late synthetic WM_SETFOCUS reaches its game loop
                // without a preceding loss and restores an uninitialized zero.
                // Keep the existing Gizmondo/legacy startup sequence unchanged.
                let hwnd = ctx.kernel.create_frame_hwnd;
                if ctx.kernel.create_stage == CreateStage::Size
                    && ctx.kernel.gapi_action_key == pocket_kernel::gapi::VK_RETURN
                    && !matches!(frame.args[1], 0 | 4 | 8)
                    // An already visible window receives a redundant ShowWindow.
                    // Do not pull focus ahead of its queued activation here either.
                    && (!defer_initial_focus(ctx.kernel, hwnd)
                        || ctx.kernel.pending_startup.iter().any(|m| m.0 == WM_SHOWWINDOW))
                    && ctx
                        .kernel
                        .pending_startup
                        .iter()
                        .any(|m| m.0 == WM_SETFOCUS)
                {
                    if let Some(proc_va) = ctx
                        .kernel
                        .window_procs
                        .get(&hwnd)
                        .copied()
                        .filter(|p| *p != 0)
                    {
                        ctx.kernel.pending_startup.retain(|m| m.0 != WM_SETFOCUS);
                        ctx.kernel.create_stage = CreateStage::InitialFocus;
                        ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
                        prepare_window_callback(
                            ctx.cpu,
                            ctx.thunk.thunk_va,
                            [hwnd, WM_SETFOCUS, 0, 0],
                        )?;
                        return Ok(Some(DispatchOutcome::JumpTo(proc_va)));
                    }
                }
                finish_window_callback(ctx.kernel);
                frame.restore_preserving_r0(ctx.cpu)?;
                return Ok(Some(DispatchOutcome::ReturnedR0(1)));
            }
        }
    }
    Ok(None)
}

fn publish_created_window(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    class_name: &str,
    style: u32,
    ex_style: u32,
    parent: u32,
    rect: (i32, i32, i32, i32),
) -> Result<(), KernelError> {
    if style & 0x40000000 == 0 {
        let menu = ctx.arg_u32(9)?;
        if ctx.kernel.menu_items.contains_key(&menu) {
            ctx.kernel.window_menus.insert(hwnd, menu);
        }
    }
    if style & 0x4000_0000 != 0 {
        let id = ctx.arg_u32(9)?;
        ctx.kernel.window_ids.insert(hwnd, id);
    }
    ctx.kernel
        .window_threads
        .insert(hwnd, ctx.kernel.current_thread);
    ctx.kernel.window_input_contexts.remove(&hwnd);
    ctx.kernel.window_rects.insert(hwnd, rect);
    updown::initialize(ctx, hwnd);
    log::debug!("window geometry hwnd=0x{hwnd:08x} class={class_name:?} parent=0x{parent:08x} id={} style=0x{style:08x} rect={rect:?}",ctx.arg_u32(9)?);
    ctx.kernel.window_styles.insert(hwnd, (style, ex_style));
    ctx.kernel.window_parents.insert(
        hwnd,
        if parent == 0 {
            FAKE_DESKTOP_HWND
        } else {
            parent
        },
    );
    if !ctx.kernel.window_aux.classic.enabled && style & 0x4000_0000 == 0 {
        ctx.kernel
            .window_aux
            .classic
            .raise(hwnd, ex_style & 8 != 0, &ctx.kernel.window_styles);
    }
    ctx.kernel
        .window_visibility
        .insert(hwnd, style & 0x1000_0000 != 0);
    Ok(())
}

fn allocate_create_struct(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    class_arg: u32,
    parent: u32,
    style: u32,
    rect: (i32, i32, i32, i32),
) -> Result<u32, KernelError> {
    let create_struct = ctx.kernel.heap.alloc(0x40).unwrap_or(0);
    if create_struct != 0 {
        // CREATESTRUCTW: lpCreateParams, hInstance, hMenu, hwndParent, cy,
        // cx, y, x, style, lpszName, lpszClass, dwExStyle. Real WndProcs
        // dereference these (Bejeweled reads the class name string on
        // WM_CREATE), so fill every field from the actual CreateWindowExW
        // arguments instead of leaving them zeroed.
        let ex_style = ctx.arg_u32(0)?;
        let window_name = ctx.arg_u32(2)?;
        let x = rect.0 as u32;
        let y = rect.1 as u32;
        let cx = rect.2 as u32;
        let cy = rect.3 as u32;
        let h_menu = ctx.arg_u32(9)?;
        let h_instance = ctx.arg_u32(10)?;
        let create_params = ctx.arg_u32(11)?;
        let h_instance = if h_instance != 0 {
            h_instance
        } else {
            FAKE_MODULE_HANDLE
        };
        let fields: [u32; 12] = [
            create_params,
            h_instance,
            h_menu,
            parent,
            cy,
            cx,
            y,
            x,
            style,
            window_name,
            class_arg,
            ex_style,
        ];
        let mut buf = [0u8; 0x40];
        for (index, value) in fields.iter().enumerate() {
            buf[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        ctx.cpu.write_mem(create_struct, &buf)?;
        if hwnd == FAKE_HWND {
            // Only WS_VISIBLE requests an implicit show. A hidden window
            // can pump messages before its first explicit ShowWindow.
            ctx.kernel.pending_startup.clear();
            if window_is_visible(ctx.kernel, hwnd) {
                let (w, h) = screen_dims(ctx);
                ctx.kernel.pending_startup.extend([
                    (WM_SIZE, 0, (w & 0xffff) | ((h & 0xffff) << 16)),
                    (WM_SHOWWINDOW, 1, 0),
                    (WM_ACTIVATE, 1, 0),
                    (WM_SETFOCUS, 0, 0),
                ]);
            }
        }
    }
    Ok(create_struct)
}

// Overlapped windows can defer focus while activation is pending.
// An implicit show consumes focus during creation, before ShowWindow.
// Popups and initially hidden windows retain synchronous first-show focus.
fn defer_initial_focus(kernel: &KernelState, hwnd: u32) -> bool {
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    kernel
        .window_styles
        .get(&hwnd)
        .is_some_and(|&(style, _)| style & (WS_POPUP | WS_CHILD) == 0)
        && kernel.pending_startup.iter().any(|m| m.0 == WM_ACTIVATE)
}

fn activate_visible_created_window(kernel: &mut KernelState, hwnd: u32) {
    if window_is_visible(kernel, hwnd) {
        system_sound::window_event(kernel, hwnd, pocket_kernel::system_sound::SystemEvent::Open);
    }

    const WS_CHILD: u32 = 0x4000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    if kernel
        .window_styles
        .get(&hwnd)
        .is_some_and(|&(style, ex_style)| {
            style & (WS_CHILD | WS_VISIBLE) == WS_VISIBLE && ex_style & WS_EX_NOACTIVATE == 0
        })
    {
        kernel.active_window = hwnd;
        raise_window_panels(kernel, hwnd);
        kernel.gdi.pending_window_erases.insert(hwnd);
        kernel.invalidate_presentation();
    }
}

const WS_MINIMIZE: u32 = 0x2000_0000;
const SW_SHOWNORMAL: u32 = 1;
const SW_SHOW: u32 = 5;
const SW_MINIMIZE: u32 = 6;
const SW_RESTORE: u32 = 9;
const WM_KILLFOCUS: u32 = 8;

fn minimize_pocket_pc(kernel: &mut KernelState, hwnd: u32) {
    kernel.reset_foreground_input();
    kernel.active_window = 0;
    let focus = std::mem::take(&mut kernel.controls.focus);
    // Deactivate the still-restored window before committing the minimized
    // style. The high word describes its state at the activation transition.
    kernel.posted_messages.push_back((hwnd, WM_ACTIVATE, 0, 0));
    kernel
        .posted_messages
        .push_back((if focus == 0 { hwnd } else { focus }, WM_KILLFOCUS, 0, 0));
    kernel.window_styles.entry(hwnd).or_default().0 |= WS_MINIMIZE;
    kernel.invalidate_presentation();
}

pub(super) fn restore_pocket_pc(kernel: &mut KernelState, hwnd: u32) -> bool {
    if hwnd != FAKE_HWND || !kernel.pocket_pc_minimized() || kernel.posted_messages.len() > 253 {
        return false;
    }
    kernel.window_styles.entry(hwnd).or_default().0 &= !WS_MINIMIZE;
    classic_window::activate(kernel, hwnd);
    kernel.invalidate_presentation();
    true
}

/// `BOOL ShowWindow(HWND hWnd, int nCmdShow)`.
///
/// Real Windows sizes the window here and dispatches `WM_SIZE`
/// synchronously before returning. Solitaire builds its whole board
/// layout in the `WM_SIZE` arm of its `WndProc`, then starts drawing
/// straight after `ShowWindow` / `UpdateWindow` — well before it first
/// reaches its message pump. Leaving `WM_SIZE` on the startup queue
/// therefore left every pile rectangle zeroed, so the game logged
/// `Invalid call to DrawBackground!` each frame and stacked every card
/// at (0,0). Delivering it here — rather than from `CreateWindowExW`,
/// which runs before the game has allocated its state struct — matches
/// the real ordering and gives the guest a laid-out board.
pub(super) fn show_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    select_window_callback_thread(ctx.kernel);
    if let Some(outcome) = resume_window_show(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let cmd_show = ctx.arg_u32(1).unwrap_or(1);
    if cmd_show == SW_MINIMIZE
        && active_window(ctx.kernel) == hwnd
        && ctx.kernel.pocket_pc_main_window(hwnd)
    {
        let visible = window_is_visible(ctx.kernel, hwnd);
        if !visible || ctx.kernel.posted_messages.len() > 254 {
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        // A GX owner may call GXSuspend from WM_ACTIVATE itself.
        // Deactivation must not wait for the display to be released.
        minimize_pocket_pc(ctx.kernel, hwnd);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    // SW_SHOW preserves the current size state. A nested request from
    // WM_KILLFOCUS must not reactivate the window and loop back into it.
    if hwnd == FAKE_HWND && ctx.kernel.pocket_pc_minimized() {
        match cmd_show {
            SW_MINIMIZE | SW_SHOW => return Ok(DispatchOutcome::ReturnedR0(1)),
            SW_SHOWNORMAL | SW_RESTORE => {
                return Ok(DispatchOutcome::ReturnedR0(u32::from(restore_pocket_pc(
                    ctx.kernel, hwnd,
                ))));
            }
            _ => {}
        }
    }
    // Solitaire hides individual controls in a dialog using ShowWindow.
    let show = cmd_show != SW_HIDE;
    let newly_shown = show && !window_is_visible(ctx.kernel, hwnd);
    if newly_shown {
        system_sound::window_event(
            ctx.kernel,
            hwnd,
            pocket_kernel::system_sound::SystemEvent::Open,
        );
    }

    if let Some((style, _)) = ctx.kernel.window_styles.get_mut(&hwnd) {
        if show {
            *style |= 0x1000_0000;
        } else {
            *style &= !0x1000_0000;
        }
    }
    if show
        && ctx
            .kernel
            .window_styles
            .get(&hwnd)
            .is_some_and(|s| s.0 & 0x4000_0000 == 0)
    {
        if !matches!(cmd_show, 4 | 8) {
            ctx.kernel.active_window = hwnd;
            raise_window_panels(ctx.kernel, hwnd);
        }
    }
    if let Some(visible) = ctx.kernel.window_visibility.get_mut(&hwnd) {
        *visible = show;
    }
    if !show {
        if hwnd == FAKE_HWND {
            ctx.kernel.pending_startup.clear();
        }
        cancel_hidden_generated_paints(ctx.kernel);
    }
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        let id = child.id;
        let exposed_parent = (!show && child.visible).then_some(child.parent);
        let newly_shown = show && !child.visible;
        child.visible = show;
        child.style = (child.style & !0x1000_0000) | if show { 0x1000_0000 } else { 0 };
        if newly_shown {
            queue_visible_window_paints(ctx.kernel, hwnd);
        }
        if let Some(parent) = exposed_parent {
            queue_visible_window_paints(ctx.kernel, parent);
        }
        log::debug!("ShowWindow(control id={id}, cmd={cmd_show}) -> visible={show}");
        repaint_controls(ctx);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
        let changed = panel.visible != show;
        panel.visible = show;
        if show && changed {
            queue_visible_window_paints(ctx.kernel, hwnd);
        }
        if changed && ctx.kernel.wnd_proc != 0 {
            ctx.kernel.pending_message = Some((synthetic_paint_target(ctx.kernel), WM_PAINT, 0, 0));
        }
        repaint_controls(ctx);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    // Calling ShowWindow from WM_PAINT on a window that is already visible
    // must not invalidate it again and keep the message queue busy forever.
    if newly_shown && window_is_visible(ctx.kernel, hwnd) {
        queue_visible_window_paints(ctx.kernel, hwnd);
    }
    let wnd_proc = ctx.kernel.window_procs.get(&hwnd).copied().unwrap_or(0);
    // Only the first show of the main window needs the sizing pass, and
    // only once no other guest-callback detour is already in flight.
    if show
        && wnd_proc != 0
        && hwnd == FAKE_HWND
        && !ctx.kernel.synthetic_size_sent
        && ctx.kernel.create_frame.is_none()
    {
        if newly_shown && ctx.kernel.pending_startup.is_empty() {
            // Explicit show has already selected the active window above.
            // Do not replay the implicit activation from CreateWindowExW.
            ctx.kernel.pending_startup.push_back((WM_SHOWWINDOW, 1, 0));
            if ctx.kernel.active_window == hwnd && !matches!(cmd_show, 4 | 8) {
                ctx.kernel.pending_startup.push_back((WM_SETFOCUS, 0, 0));
            }
        }
        let frame = GuestCallFrame::capture(ctx.cpu)?;
        let (screen_w, screen_h) = screen_dims(ctx);
        let size_lparam = coordinates::client_lparam(screen_w as i32, screen_h as i32);
        // The queued copy would otherwise arrive a second time.
        ctx.kernel
            .pending_startup
            .retain(|&(msg, _, _)| msg != WM_SIZE);
        prepare_window_callback(ctx.cpu, ctx.thunk.thunk_va, [hwnd, WM_SIZE, 0, size_lparam])?;
        begin_window_callback(ctx.kernel, frame, CreateStage::Size, hwnd);
        ctx.kernel.synthetic_size_sent = true;
        log::debug!("WM_SIZE({screen_w}x{screen_h}) -> WndProc(0x{wnd_proc:08x}) from ShowWindow");
        return Ok(DispatchOutcome::JumpTo(wnd_proc));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn update_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    crate::window_update::update(ctx)
}

pub(super) fn call_window_proc_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let proc = ctx.arg_u32(0)?;
    let proc = local_callback_address(ctx, proc);
    let hwnd = ctx.arg_u32(1)?;
    let message = ctx.arg_u32(2)?;
    let wparam = ctx.arg_u32(3)?;
    let lparam = ctx.arg_u32(4)?;
    if proc == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    use pocket_cpu::regs::ArmReg;
    ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
    ctx.cpu.write_reg(ArmReg::R1, message)?;
    ctx.cpu.write_reg(ArmReg::R2, wparam)?;
    ctx.cpu.write_reg(ArmReg::R3, lparam)?;
    Ok(DispatchOutcome::JumpTo(proc))
}

// A native top-level WndProc can rebuild its backing DIB in response to
// WM_WINDOWPOSCHANGED. Deliver the committed outer geometry synchronously,
// then retain the usual WM_SIZE path. Keep WINDOWPOS in a guest callback
// frame so the pointer stays valid across nested calls and checkpoints.
const WM_WINDOWPOSCHANGED: u32 = 0x0047;
const SWP_NOACTIVATE: u32 = 0x10;
const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

fn finish_position_change(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    if !Frame::pending(ctx, WINCE)? {
        return crate::ce_notify::finish_window_call(ctx);
    }
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let hwnd = frame.arg(ctx, 0)?;
    // A visible overlapped window can still have its initial activation
    // pending. An activating SetWindowPos completes it synchronously. A
    // later message pump must not mistake the initial focus for a resume.
    // Recheck after each callback in case the window was hidden or replaced.
    if let Some(&(msg, wp, lp)) = ctx.kernel.pending_startup.front() {
        let next = match (frame.phase(ctx)?, msg) {
            (WM_WINDOWPOSCHANGED, WM_ACTIVATE) => {
                let pending = ctx.kernel.pending_startup.get(1);
                pending.is_some_and(|m| m.0 == WM_SETFOCUS) && defer_initial_focus(ctx.kernel, hwnd)
            }
            (WM_ACTIVATE, WM_SETFOCUS) => true,
            _ => false,
        };
        if next
            && ctx.kernel.active_window == hwnd
            && ctx.kernel.pocket_pc_main_window(hwnd)
            && ctx.kernel.window_styles.get(&hwnd).is_some_and(|s| s.1 & WS_EX_NOACTIVATE == 0)
            // WINDOWPOS starts at frame word 2. Its seventh word is flags.
            && frame.get(ctx, 8)? & SWP_NOACTIVATE == 0
        {
            let proc = native_resize_proc(ctx.kernel, hwnd);
            let result = frame.call(ctx, msg, proc, [hwnd, msg, wp, lp])?;
            ctx.kernel.pending_startup.pop_front();
            return Ok(Some(result));
        }
    }
    let old = (frame.get(ctx, 0)? as i32, frame.get(ctx, 1)? as i32);
    frame.finish(ctx, hwnd)?;
    ctx.cpu.write_reg(ArmReg::R0, hwnd)?;
    notify_window_resize(ctx, hwnd, Some(old)).map(Some)
}

fn notify_position_change(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    old_rect: Option<(i32, i32, i32, i32)>,
    old_client: Option<(i32, i32)>,
    after: u32,
    flags: u32,
) -> Result<DispatchOutcome, KernelError> {
    use crate::guest_callbacks::{self, Frame, WINCE};
    let rect = ctx.kernel.window_rects.get(&hwnd).copied();
    let proc = native_resize_proc(ctx.kernel, hwnd);
    if let (Some((x, y, w, h)), Some((cw, ch))) = (rect, old_client) {
        if old_rect != rect
            && proc != 0
            && window_thread(ctx.kernel, hwnd) == ctx.kernel.current_thread
            && ctx.kernel.controls.panel(hwnd).is_none()
            && ctx.kernel.controls.get(hwnd).is_none()
            && ctx
                .kernel
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x40000000 == 0)
        {
            let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
            let frame = Frame::enter(ctx, WINCE, owner)?;
            let result = (|| {
                frame.set(ctx, 0, cw as u32)?;
                frame.set(ctx, 1, ch as u32)?;
                let pointer = frame.address + 56;
                let pos = [hwnd, after, x as u32, y as u32, w as u32, h as u32, flags];
                ctx.cpu
                    .write_mem(pointer, &pos.map(u32::to_le_bytes).concat())?;
                frame.call(
                    ctx,
                    WM_WINDOWPOSCHANGED,
                    proc,
                    [hwnd, WM_WINDOWPOSCHANGED, 0, pointer],
                )
            })();
            if result.is_err() {
                frame.finish(ctx, 0)?;
            }
            return result;
        }
    }
    notify_window_resize(ctx, hwnd, old_client)
}

fn native_resize_proc(kernel: &KernelState, hwnd: u32) -> u32 {
    kernel.window_procs.get(&hwnd).copied().unwrap_or_else(|| {
        if hwnd == FAKE_HWND {
            kernel.wnd_proc
        } else {
            0
        }
    })
}

/// `BOOL MoveWindow(HWND hWnd, int X, int Y, int nWidth, int nHeight, BOOL bRepaint)`.
///
/// Controls are routinely created `0x0` and positioned from the parent's
/// `WM_SIZE` handler, which is exactly what CERF BlankApp does — so
/// without this the buttons and the edit field would never acquire a
/// rectangle and nothing would be drawn or hit-tested.
pub(super) fn move_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = finish_position_change(ctx)? {
        return Ok(outcome);
    }

    let hwnd = ctx.arg_u32(0)?;
    let old_rect = ctx.kernel.window_rects.get(&hwnd).copied();
    let old_client = window_client_size(ctx.kernel, hwnd);
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    let y = if ctx.kernel.controls.panel(hwnd).is_some() {
        dialog_work_area_top(ctx.kernel, hwnd).map_or(y, |top| y.max(top))
    } else {
        y
    };
    let w = ctx.arg_u32(3)? as i32;
    let h = ctx.arg_u32(4)? as i32;
    if ctx.kernel.window_rects.contains_key(&hwnd) {
        ctx.kernel
            .window_rects
            .insert(hwnd, (x, y, w.max(0), h.max(0)));
    }
    if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
        panel.x = x;
        panel.y = y;
        panel.w = w.max(0);
        panel.h = h.max(0);
        log::debug!("MoveWindow(dialog 0x{hwnd:08x}) -> ({x},{y},{w},{h})");
        repaint_controls(ctx);
    }
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        child.x = x;
        child.y = y;
        child.w = w;
        child.h = h;
        choice_controls::layout_edit(ctx.kernel, hwnd);
        log::debug!("MoveWindow(0x{hwnd:08x}) -> ({x},{y},{w},{h})");
        repaint_controls(ctx);
    }
    resize_window_dc(ctx.kernel, hwnd);
    let repaint = ctx.arg_u32(5)? != 0;
    if repaint {
        queue_visible_window_paints(ctx.kernel, hwnd);
    }
    // MoveWindow preserves z-order and activation.
    let flags = 0x04 | 0x10 | if repaint { 0 } else { 0x08 };
    notify_position_change(ctx, hwnd, old_rect, old_client, 0, flags)
}

/// `SetWindowPos(hWnd, hWndInsertAfter, X, Y, cx, cy, uFlags)`
///
/// The same repositioning as [`move_window`], reached by a different
/// route: the caller may ask for the move only, the resize only, or
/// neither, via `SWP_NOMOVE` / `SWP_NOSIZE`.
pub(super) fn set_window_pos(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = finish_position_change(ctx)? {
        return Ok(outcome);
    }

    let values = [
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
        ctx.arg_u32(6).unwrap_or(0),
    ];
    let old_rect = ctx.kernel.window_rects.get(&values[0]).copied();
    let old_client = apply_window_pos_values(ctx, values);
    notify_position_change(ctx, values[0], old_rect, old_client, values[1], values[6])
}

/// The ordinary and deferred APIs share geometry, invalidation and DC lifetime.
pub(super) fn apply_window_pos_values(
    ctx: &mut CallCtx<'_>,
    values: [u32; 7],
) -> Option<(i32, i32)> {
    const SWP_NOSIZE: u32 = 1;
    const SWP_NOMOVE: u32 = 2;
    const SWP_NOZORDER: u32 = 4;
    const SWP_SHOWWINDOW: u32 = 0x40;
    const HWND_TOPMOST: u32 = u32::MAX;
    const HWND_NOTOPMOST: u32 = u32::MAX - 1;
    let [hwnd, insert_after, x, y, w, h, flags] = values;
    let old_client = window_client_size(ctx.kernel, hwnd);
    let (x, y, w, h) = (x as i32, y as i32, w as i32, h as i32);
    let y = if ctx.kernel.controls.panel(hwnd).is_some() {
        dialog_work_area_top(ctx.kernel, hwnd).map_or(y, |top| y.max(top))
    } else {
        y
    };
    let old_rect = ctx
        .kernel
        .window_rects
        .get(&hwnd)
        .copied()
        .or_else(|| ctx.kernel.controls.get(hwnd).map(|c| (c.x, c.y, c.w, c.h)));
    let was_visible = window_is_visible(ctx.kernel, hwnd);
    if flags & SWP_NOZORDER == 0 {
        ctx.kernel.controls.set_child_z_order(hwnd, insert_after);
        if ctx.kernel.window_aux.classic.enabled
            || matches!(insert_after, HWND_TOPMOST | HWND_NOTOPMOST)
            || ctx
                .kernel
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x4000_0000 == 0)
        {
            ctx.kernel.window_aux.classic.position(
                hwnd,
                insert_after,
                &mut ctx.kernel.window_styles,
                &ctx.kernel.window_parents,
            );
        }
    }
    log::debug!("SetWindowPos(0x{hwnd:08x}, after=0x{insert_after:08x}, ({x},{y},{w},{h}), flags=0x{flags:04x})");
    let moved = flags & SWP_NOMOVE == 0;
    let sized = flags & SWP_NOSIZE == 0;
    if flags & 0xc0 != 0 {
        let visible = flags & 0x40 != 0;
        ctx.kernel.window_visibility.insert(hwnd, visible);
        if let Some((style, _)) = ctx.kernel.window_styles.get_mut(&hwnd) {
            *style = (*style & !0x1000_0000) | if visible { 0x1000_0000 } else { 0 };
        }
        if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
            child.visible = visible;
            child.style = (child.style & !0x1000_0000) | if visible { 0x1000_0000 } else { 0 };
        }
        if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
            panel.visible = visible;
        }
    }
    if let Some(mut rect) = ctx.kernel.window_rects.get(&hwnd).copied() {
        if moved {
            rect.0 = x;
            rect.1 = y;
        }
        if sized {
            rect.2 = w.max(0);
            rect.3 = h.max(0);
        }
        ctx.kernel.window_rects.insert(hwnd, rect);
    }
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        if moved {
            child.x = x;
            child.y = y;
        }
        if sized {
            child.w = w;
            child.h = h;
            choice_controls::layout_edit(ctx.kernel, hwnd);
        }
        repaint_controls(ctx);
    } else if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
        if moved {
            panel.x = x;
            panel.y = y;
        }
        if sized {
            panel.w = w;
            panel.h = h;
        }
        // Moving the panel moves its children with it and uncovers
        // whatever it used to sit over, so the frame window has to
        // repaint too — the controls alone would leave the old panel
        // face behind.
        if ctx.kernel.wnd_proc != 0 {
            ctx.kernel.pending_message = Some((synthetic_paint_target(ctx.kernel), WM_PAINT, 0, 0));
        }
        repaint_controls(ctx);
    }
    let new_rect = ctx
        .kernel
        .window_rects
        .get(&hwnd)
        .copied()
        .or_else(|| ctx.kernel.controls.get(hwnd).map(|c| (c.x, c.y, c.w, c.h)));
    cancel_hidden_generated_paints(ctx.kernel);
    let visible = window_is_visible(ctx.kernel, hwnd);
    if visible && flags & (SWP_SHOWWINDOW | SWP_NOACTIVATE) == SWP_SHOWWINDOW {
        activate_window(ctx, hwnd);
    }
    if flags & 0x8 == 0 && (old_rect != new_rect || was_visible != visible) {
        // Moving/hiding a native child exposes its parent. Compositing only
        // the new position leaves the previous pixels in the display and in
        // the parent's backing surface. Request normal guest erasure/painting.
        let parent = ctx
            .kernel
            .window_parents
            .get(&hwnd)
            .copied()
            .or_else(|| ctx.kernel.controls.get(hwnd).map(|c| c.parent));
        if let Some(parent) = parent.filter(|p| *p != 0 && *p != hwnd) {
            queue_visible_window_paints(ctx.kernel, parent);
        }
        if visible {
            queue_visible_window_paints(ctx.kernel, hwnd);
        }
    }
    if flags & 0x40 != 0 && flags & 0x8 == 0 {
        queue_visible_window_paints(ctx.kernel, hwnd);
    }
    resize_window_dc(ctx.kernel, hwnd);
    old_client
}

// MoveWindow/SetWindowPos send WM_SIZE before returning to their caller on
// the owning thread. Deferring it until GetMessage breaks nested layout during
// initialization. Keep the existing queue for windows owned by another thread.
pub(super) fn notify_window_resize(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    old_client: Option<(i32, i32)>,
) -> Result<DispatchOutcome, KernelError> {
    let new_client = window_client_size(ctx.kernel, hwnd);
    if old_client == new_client {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let Some((w, h)) = new_client else {
        return Ok(DispatchOutcome::ReturnedR0(1));
    };
    let proc = native_resize_proc(ctx.kernel, hwnd);
    let owner = ctx.kernel.window_threads.get(&hwnd).copied().unwrap_or(0);
    if proc != 0 && owner == ctx.kernel.current_thread {
        ctx.kernel
            .posted_messages
            .retain(|m| m.0 != hwnd || m.1 != WM_SIZE);
        let lp = coordinates::client_lparam(w, h);
        return crate::ce_notify::begin_window_call(ctx, proc, [hwnd, WM_SIZE, 0, lp]);
    }
    // queue_window_size expects outer dimensions and computes dialog clients.
    let (w, h) = ctx
        .kernel
        .window_rects
        .get(&hwnd)
        .map(|r| (r.2, r.3))
        .or_else(|| ctx.kernel.controls.panel(hwnd).map(|p| (p.w, p.h)))
        .unwrap_or((w, h));
    queue_window_size(ctx.kernel, hwnd, w, h);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(crate) fn queue_window_size(kernel: &mut KernelState, hwnd: u32, w: i32, h: i32) {
    let (w, h) = if let Some(p) = kernel.controls.panel(hwnd) {
        (
            w - 2 * i32::from(p.border),
            h - 2 * i32::from(p.border) - p.caption_h(),
        )
    } else {
        (w, h)
    };
    if hwnd != FAKE_HWND && kernel.posted_messages.len() < 256 {
        kernel
            .posted_messages
            .retain(|m| m.0 != hwnd || m.1 != WM_SIZE);
        kernel.posted_messages.push_back((
            hwnd,
            WM_SIZE,
            0,
            coordinates::client_lparam(w.max(0), h.max(0)),
        ));
    }
}

/// `DefWindowProcW(hwnd, msg, wParam, lParam)`.
///
/// Default processing for window messages.
///
/// Background erasure is a separate `WM_ERASEBKGND` operation, or a
/// pending erase requested by initial painting / `InvalidateRect(..., TRUE)`.
/// The synthetic pump also sends periodic `WM_PAINT` messages without an
/// invalid region. Spider-Man - Toxic City forwards those to this handler
/// while presenting its own frames; erasing on every synthetic paint made
/// the screen flash white between its blits.
pub(super) fn def_window_proc_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let closing = callback_frame_index(
        &ctx.kernel.window_destroy_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    )
    .is_some();
    if closing || ctx.arg_u32(1)? == 0x10 {
        // WM_CLOSE: default is DestroyWindow, not a no-op.
        return destroy_window(ctx).map(|out| match out {
            DispatchOutcome::ReturnedR0(_) => DispatchOutcome::ReturnedR0(0),
            other => other,
        });
    }

    if let Some(outcome) = control_color::resume(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = list_paint::resume(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_owner_draw(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_control_notify(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    if message == LIST_SELECTION_NOTIFY {
        let index = ctx.arg_u32(2)?;
        let packed = ctx.arg_u32(3)?;
        return list_selection_notification(ctx, hwnd, index, packed);
    }
    if message == WM_LBUTTONUP
        && !ctx.kernel.controls.doc_lists.contains_key(&hwnd)
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ListView)
    {
        return list_view_button_up(ctx, hwnd);
    }
    if message == 0x205
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ListView)
    {
        return list_view_context_menu(ctx);
    }
    if let Some(outcome) = default_context_menu(ctx, hwnd, message)? {
        return Ok(outcome);
    }
    if let Some(outcome) = classic_window::default_message(ctx, hwnd)? {
        return Ok(outcome);
    }
    if matches!(ctx.arg_u32(1)?, 0x7f | 0x80) {
        let kind = ctx.arg_u32(2)?;
        if kind > 1 {
            set_thread_error(ctx, 87);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        // Private nonclient metadata, like the existing dialog/toolbar slots.
        // window_extra owns teardown and snapshot record 0x0820 preserves it.
        let slot = -1300 - kind as i32;
        let previous = ctx
            .kernel
            .window_extra
            .get(&(hwnd, slot))
            .copied()
            .unwrap_or(0);
        if ctx.arg_u32(1)? == 0x80 {
            let icon = ctx.arg_u32(3)?;
            if icon != 0 && !ctx.kernel.gdi.icons.contains_key(&icon) {
                set_thread_error(ctx, 6);
                return Ok(DispatchOutcome::ReturnedR0(0));
            }
            if icon == 0 {
                ctx.kernel.window_extra.remove(&(hwnd, slot));
            } else {
                ctx.kernel.window_extra.insert((hwnd, slot), icon);
            }
        }
        return Ok(DispatchOutcome::ReturnedR0(previous));
    }
    if ctx.arg_u32(1)? == WM_PAINT {
        validate_window_paint(ctx.kernel, hwnd);
    }
    if ctx.kernel.controls.get(hwnd).is_none() {
        match ctx.arg_u32(1)? {
            0x0c => {
                let ptr = ctx.arg_u32(3)?;
                ctx.cpu.write_reg(ArmReg::R1, ptr)?;
                return set_window_text_w(ctx);
            }
            0x0d => {
                let count = ctx.arg_u32(2)?;
                let ptr = ctx.arg_u32(3)?;
                ctx.cpu.write_reg(ArmReg::R1, ptr)?;
                ctx.cpu.write_reg(ArmReg::R2, count)?;
                return get_window_text_w(ctx);
            }
            0x0e => return get_window_text_length_w(ctx),
            _ => {}
        }
    }
    if ctx.kernel.gdi.shell_menus.bars.contains_key(&hwnd) {
        let message = ctx.arg_u32(1)?;
        let wp = ctx.arg_u32(2)?;
        let lp = ctx.arg_u32(3)?;
        if let Some(value) = toolbar::message(ctx, hwnd, message, wp, lp)? {
            return Ok(DispatchOutcome::ReturnedR0(value));
        }
    }
    let is_toolbar = ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.class == ControlClass::Toolbar);
    // Native toolbar procedures relay child/menu commands to their notification
    // owner. Subclasses reach this path through their saved base procedure.
    let is_command_band = ctx
        .kernel
        .controls
        .get(hwnd)
        .is_some_and(|c| c.class == ControlClass::Rebar && c.rebar.command_bands);
    if (is_toolbar || is_command_band)
        && matches!(ctx.arg_u32(1)?, WM_COMMAND | 0x2b | 0x2c | 0x2e | 0x2f)
    {
        let parent = ctx
            .kernel
            .window_extra
            .get(&(hwnd, -1201))
            .copied()
            .unwrap_or_else(|| ctx.kernel.controls.get(hwnd).unwrap().parent);
        if parent != 0 && parent != hwnd {
            ctx.cpu.write_reg(ArmReg::R0, parent)?;
            return send_message_w(ctx);
        }
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    match ctx.arg_u32(1)? {
        0x400 if !is_toolbar => {
            let id = ctx
                .kernel
                .window_extra
                .get(&(hwnd, -1200))
                .copied()
                .or_else(|| {
                    ctx.kernel
                        .controls
                        .children_of(hwnd)
                        .into_iter()
                        .filter_map(|h| ctx.kernel.controls.get(h))
                        .find(|c| c.class == ControlClass::Button && c.style & 0xf == 1)
                        .map(|c| c.id)
                });
            return Ok(DispatchOutcome::ReturnedR0(
                id.map_or(0, |id| 0x534b0000 | (id & 0xffff)),
            ));
        }
        0x401 if !is_toolbar => {
            let id = ctx.arg_u32(2)?;
            ctx.kernel.window_extra.insert((hwnd, -1200), id);
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
        _ => {}
    }
    if ctx.arg_u32(1)? == WM_ERASEBKGND {
        return erase_background_message(ctx, hwnd);
    }
    if ctx.kernel.controls.get(hwnd).is_some() {
        return default_control_message(ctx, hwnd, is_toolbar);
    }
    let _hwnd = ctx.arg_u32(0)?;
    let message = ctx.arg_u32(1)?;
    match message {
        WM_PAINT => {
            if ctx.kernel.controls.panel(hwnd).is_some() {
                return control_color::paint(ctx, hwnd, true);
            }
            if ctx.kernel.window_background_erase_pending {
                erase_window_background(ctx);
            }
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        _ => Ok(DispatchOutcome::ReturnedR0(0)),
    }
}

fn default_context_menu(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    message: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if ctx.kernel.supports_context_menus() {
        if matches!(message, 0x205 | 0xa5)
            && !ctx
                .kernel
                .controls
                .get(hwnd)
                .is_some_and(|c| c.class == ControlClass::ListView)
        {
            let point = ctx.arg_u32(3)?;
            let screen = if message == 0xa5 {
                point
            } else {
                mouse_screen_lparam(ctx.kernel, hwnd, point)
            };
            ctx.cpu.write_reg(ArmReg::R1, 0x7b)?;
            ctx.cpu.write_reg(ArmReg::R2, hwnd)?;
            ctx.cpu.write_reg(ArmReg::R3, screen)?;
            return send_message_w(ctx).map(Some);
        }
        if message == 0x7b {
            let parent = ctx
                .kernel
                .controls
                .get(hwnd)
                .map(|c| c.parent)
                .or_else(|| {
                    ctx.kernel
                        .window_styles
                        .get(&hwnd)
                        .filter(|s| s.0 & 0x40000000 != 0)
                        .and_then(|_| ctx.kernel.window_parents.get(&hwnd).copied())
                })
                .filter(|h| *h != 0 && *h != hwnd);
            if let Some(parent) = parent {
                ctx.cpu.write_reg(ArmReg::R0, parent)?;
                return send_message_w(ctx).map(Some);
            }
            return Ok(Some(DispatchOutcome::ReturnedR0(0)));
        }
    }

    Ok(None)
}
fn erase_background_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.controls.panel(hwnd).is_some() {
        return control_color::paint(ctx, hwnd, true);
    }
    let requested_dc = ctx.arg_u32(2)?;
    let dc = if requested_dc != 0 && ctx.kernel.gdi.dc(requested_dc).is_some() {
        requested_dc
    } else {
        window_dc(ctx, hwnd)
    };
    let erased = if window_graphics::erase_scroll_region(ctx, hwnd, dc)? {
        true
    } else if dc == GDI_SCREEN_DC {
        erase_window_background(ctx);
        true
    } else {
        erase_child_background(ctx, hwnd, dc)?
    };
    Ok(DispatchOutcome::ReturnedR0(u32::from(erased)))
}
// A single-line WM_SETTEXT also notifies when the text is unchanged.
// Selection and font changes only reposition the caret.
fn edit_notification(message: u32, style: u32, changed: bool) -> bool {
    changed || (message == 0xc && style & 4 == 0)
}

#[cfg(test)]
mod edit_notification_tests {
    use super::edit_notification;
    #[test]
    fn unchanged_text_only_notifies_on_single_line_settext() {
        assert!(edit_notification(0xc, 0, false));
        assert!(!edit_notification(0xc, 4, false));
        assert!(edit_notification(0xc, 4, true));
        assert!(!edit_notification(0xb1, 0, false));
        assert!(!edit_notification(0x30, 0, false));
        assert!(edit_notification(0x102, 0, true));
    }
}

fn default_control_message(
    ctx: &mut CallCtx<'_>,
    hwnd: u32,
    is_toolbar: bool,
) -> Result<DispatchOutcome, KernelError> {
    let message = ctx.arg_u32(1)?;
    let wp = ctx.arg_u32(2)?;
    let lp = ctx.arg_u32(3)?;
    if message == WM_PAINT
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ListView)
    {
        return list_paint::paint(ctx, hwnd);
    }
    if message == WM_PAINT
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::Button && c.style & 0xf == 0xb)
    {
        return paint_owner_draw(ctx, hwnd);
    }
    if let Some(outcome) = common_controls::dispatch(ctx, hwnd, message, wp, lp, false)? {
        return Ok(outcome);
    }
    if let Some(outcome) = updown::dispatch(ctx, hwnd, message, wp, lp, false)? {
        return Ok(outcome);
    }
    let mutating = matches!(message, 0xc | 0x100 | 0x102 | 0xc2 | 0xc7 | 0x300..=0x304);
    let before = mutating.then(|| ctx.kernel.controls.get(hwnd).unwrap().text.clone());
    if message == WM_PAINT {
        // A subclass forwarding WM_PAINT explicitly requests the
        // standard toolbar renderer. Command-bar menu projections
        // already own this control's presentation.
        if is_toolbar && !ctx.kernel.gdi.shell_menus.bars.contains_key(&hwnd) {
            let toolbar = &mut ctx.kernel.controls.get_mut(hwnd).unwrap().toolbar;
            if std::mem::take(&mut toolbar.native_paint) {
                ctx.kernel.framebuffer.mark_dirty();
            }
        }
        return control_color::paint(ctx, hwnd, false);
    }
    if message == 0x1030
        && ctx
            .kernel
            .controls
            .get(hwnd)
            .is_some_and(|c| c.class == ControlClass::ListView)
    {
        return list_sort::start(ctx, hwnd, wp, lp);
    }
    if let Some(outcome) = list_edit::dispatch(ctx, hwnd, message, wp)? {
        return Ok(outcome);
    }
    if let Some(outcome) = list_paint::query_item(ctx, hwnd, message, wp, lp)? {
        return Ok(outcome);
    }
    let result = control_message(ctx, hwnd, message, wp, lp)?;
    if mutating || message == 0x14e {
        choice_controls::sync_edit(ctx.kernel, hwnd);
    }

    let control = ctx.kernel.controls.get(hwnd).unwrap();
    let editable = control.class == ControlClass::Edit || control.has_combo_edit();
    let changed = editable
        && before
            .as_ref()
            .is_some_and(|before| control.text != *before);
    let notify = editable && edit_notification(message, control.style, changed);
    if editable && (changed || matches!(message, 0xb1 | 0x30)) {
        let face = pocket_kernel::text::selected(&ctx.kernel.gdi, control.font);
        ctx.kernel
            .controls
            .get_mut(hwnd)
            .unwrap()
            .edit_scroll_caret(face.as_ref());
    }
    if notify {
        let control = ctx.kernel.controls.get(hwnd).unwrap();
        let state = pocket_kernel::ControlNotifyFrame {
            thread: ctx.kernel.current_thread,
            thunk: ctx.thunk.thunk_va,
            frame: GuestCallFrame {
                args: [hwnd, message, wp, lp],
                sp: ctx.cpu.read_reg(ArmReg::Sp)?,
                lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            },
            parent: control.parent,
            hwnd,
            id: control.id,
            result,
            stage: 0,
        };
        return advance_control_notify(ctx, state);
    }
    Ok(DispatchOutcome::ReturnedR0(result))
}

/// `DefDlgProcW(hwnd, msg, wParam, lParam)` default processing.
///
/// CoPilot UK calls this from its dialog window procedure on WM_INITDIALOG.
/// That message's *default* window-procedure result is zero (it is the
/// application's DialogProc, not DefDlgProc, that returns TRUE/FALSE for
/// initial focus). The guest dialog procedure is delivered separately by
/// CreateDialogIndirectParamW / DialogBoxIndirectParamW in this HLE.
/// A dialog has a separate DWL_DLGPROC callback. MFC replaces it while
/// subclassing the default dialog window; preserve that distinction and
/// return through a saved frame before applying default processing.
pub(super) fn def_dlg_proc_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    // A default dialog paint can enter a native colour/custom-draw callback.
    // Its return value is not a fresh HWND/argument list.
    if let Some(outcome) = control_color::resume(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = list_paint::resume(ctx)? {
        return Ok(outcome);
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    if let Some(index) = callback_frame_index(
        &ctx.kernel.dialog_default_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |(t, thunk, frame)| (*t, *thunk, frame.sp),
    ) {
        let result = ctx.cpu.read_reg(ArmReg::R0)?;
        let (_, _, frame) = ctx.kernel.dialog_default_frames.remove(index);
        for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
            .into_iter()
            .zip(frame.args)
        {
            ctx.cpu.write_reg(reg, value)?;
        }
        ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
        if result != 0 {
            // These dialog messages return the callback result directly;
            // ordinary handled messages use DWL_MSGRESULT instead.
            let direct = matches!(
                frame.args[1],
                WM_INITDIALOG | 0x002e | 0x002f | 0x0037 | 0x0039 | 0x0132..=0x0138
            );
            return Ok(DispatchOutcome::ReturnedR0(if direct {
                result
            } else {
                ctx.kernel
                    .window_extra
                    .get(&(frame.args[0], 0))
                    .copied()
                    .unwrap_or(0)
            }));
        }
        return def_window_proc_w(ctx);
    }
    let hwnd = ctx.arg_u32(0)?;
    let proc = ctx
        .kernel
        .window_extra
        .get(&(hwnd, 4))
        .copied()
        .unwrap_or(0);
    if proc == 0 {
        return def_window_proc_w(ctx);
    }
    let frame = GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        sp,
    };
    ctx.kernel.window_extra.insert((hwnd, 0), 0);
    ctx.kernel
        .dialog_default_frames
        .push((ctx.kernel.current_thread, ctx.thunk.thunk_va, frame));
    ctx.cpu.write_reg(ArmReg::Lr, ctx.thunk.thunk_va)?;
    Ok(DispatchOutcome::JumpTo(proc))
}

pub(super) fn get_dlg_item(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    if let Some(child) = ctx.kernel.controls.by_id(hwnd, id) {
        let found = child.hwnd;
        log::trace!("GetDlgItem(0x{hwnd:08x}, {id}) -> 0x{found:08x}");
        return Ok(DispatchOutcome::ReturnedR0(found));
    }
    if let Some(edit) = choice_controls::edit_child(ctx.kernel, hwnd, id) {
        return Ok(DispatchOutcome::ReturnedR0(edit));
    }
    let found = ctx
        .kernel
        .window_ids
        .iter()
        .find_map(|(child, child_id)| {
            (*child_id == id && ctx.kernel.window_parents.get(child) == Some(&hwnd))
                .then_some(*child)
        })
        .unwrap_or(0);
    // Returning the parent for a missing id makes MFC's pane search recurse
    // into itself (CoPilot GetDlgItem(AFX_IDW_PANE_FIRST) at 0x7e95c).
    Ok(DispatchOutcome::ReturnedR0(found))
}

/// GetDlgItemTextW resolves the child in this dialog, then sends WM_GETTEXT.
/// NFS's registration dialog uses this API, not GetWindowTextW: a missing
/// handler returned zero and left its code buffer empty despite visible input.
/// Preserve native/subclassed WM_GETTEXT handling through SendMessage's route.
pub(super) const PRIMARY_MONITOR: u32 = 0xdead_4d00;

pub(super) fn monitor_from_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    if flags > 2 {
        ctx.kernel.set_last_error(87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let exists = ctx.kernel.window_rects.contains_key(&hwnd)
        || ctx.kernel.controls.get(hwnd).is_some()
        || ctx.kernel.controls.panel(hwnd).is_some()
        || hwnd == FAKE_DESKTOP_HWND;
    Ok(DispatchOutcome::ReturnedR0(if exists || flags != 0 {
        PRIMARY_MONITOR
    } else {
        0
    }))
}

pub(super) fn get_monitor_info(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let monitor = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let size = ctx.cpu.read_u32_le(output).ok().unwrap_or(0);
    if monitor != PRIMARY_MONITOR || output == 0 || !matches!(size, 40 | 104) {
        ctx.kernel.set_last_error(87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (w, h) = screen_dims(ctx);
    let mut bytes = vec![0; size as usize];
    for (at, value) in [(0, size), (12, w), (16, h), (28, w), (32, h), (36, 1)] {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    if size == 104 {
        for (i, unit) in PRIMARY_DISPLAY_NAME.encode_utf16().enumerate() {
            bytes[40 + i * 2..42 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    if ctx.cpu.write_mem(output, &bytes).is_err() {
        ctx.kernel.set_last_error(87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn get_dlg_item_text_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    let buffer = ctx.arg_u32(2)?;
    let capacity = ctx.arg_u32(3)?;
    if buffer == 0 || capacity as i32 <= 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let DispatchOutcome::ReturnedR0(child) = get_dlg_item(ctx)? else {
        unreachable!()
    };
    if child == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    for (reg, value) in [
        (ArmReg::R0, child),
        (ArmReg::R1, 0x000d),
        (ArmReg::R2, capacity),
        (ArmReg::R3, buffer),
    ] {
        ctx.cpu.write_reg(reg, value)?;
    }
    send_message_w(ctx)
}

/// `CheckRadioButton(hDlg, nIDFirst, nIDLast, nIDCheckButton)`
///
/// Checks one radio button in an id range and clears every other button
/// in that range. Solitaire calls this from `WM_INITDIALOG` to reflect
/// the stored Draw and Scoring settings, so without it the Options
/// dialog opens with no radio selected in either group.
pub(super) fn check_radio_button(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let first = ctx.arg_u32(1)?;
    let last = ctx.arg_u32(2)?;
    let check = ctx.arg_u32(3)?;
    let hit = ctx
        .kernel
        .controls
        .check_radio_range(hwnd, first, last, check);
    log::debug!("CheckRadioButton(ids {first}..={last}, check {check}) -> {hit} affected");
    if hit > 0 {
        repaint_controls(ctx);
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(hit > 0)))
}

pub(super) fn enum_windows(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let callback = ctx.arg_u32(0)?;
    let lparam = ctx.arg_u32(1)?;
    if callback != 0 {
        use pocket_cpu::regs::ArmReg;
        ctx.cpu.write_reg(ArmReg::R0, FAKE_HWND)?;
        ctx.cpu.write_reg(ArmReg::R1, lparam)?;
        log::debug!("EnumWindows callback trampoline -> 0x{callback:08x}");
        return Ok(DispatchOutcome::JumpTo(callback));
    }
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Check the window and its child-parent chain, not its owner chain.
/// CoPilot creates WS_VISIBLE children inside a still-hidden dialog, then
/// probes one at 0x50fe4 during its constructor (caller 0x4d2c0). Reporting
/// only the child's style enters 0x529a0 before object+0x1b4 is initialized.
pub(crate) fn window_is_visible(kernel: &KernelState, hwnd: u32) -> bool {
    kernel.window_tree_visible(hwnd, is_legacy_hwnd_namespace)
}

/// IsWindowVisible includes hidden ancestors without changing the child's
/// own WS_VISIBLE bit. An owned top-level popup has no child-parent chain.
pub(super) fn is_window_visible(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let visible = ctx
        .kernel
        .shell_registration
        .taskbar_windows
        .foreign
        .contains_key(&hwnd)
        || window_is_visible(ctx.kernel, hwnd);
    Ok(DispatchOutcome::ReturnedR0(u32::from(visible)))
}

/// `IsWindowEnabled(hwnd)`
///
/// Controls retain their live enabled state; ordinary windows use WS_DISABLED.
/// Unstyled legacy live handles remain enabled (including Bejeweled's name
/// entry), rather than overriding explicitly disabled dialog/window state.
pub(super) fn is_window_enabled(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        crate::window_enable::locally_enabled(ctx.kernel, hwnd),
    )))
}

/// `GetWindowThreadProcessId(hwnd, lpdwProcessId)`
///
/// One process, one UI thread: report the main thread's id and, when
/// asked, the process id `GetCurrentProcessId` hands out.
pub(super) fn get_window_thread_process_id(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let process_id_out = ctx.arg_u32(1)?;
    if process_id_out != 0 {
        ctx.cpu.write_mem(
            process_id_out,
            &ctx.kernel.object_handles.process_id().to_le_bytes(),
        )?;
    }
    let owner = ctx.kernel.window_threads.get(&hwnd).copied().unwrap_or(0);
    let id = owner
        .checked_sub(1)
        .and_then(|i| ctx.kernel.threads.get(i))
        .map_or(MAIN_THREAD_ID, |t| t.id);
    Ok(DispatchOutcome::ReturnedR0(id))
}

/// `BOOL DestroyWindow(HWND hWnd)`.
///
/// Destroying a control just drops it. Destroying the top-level window
/// is how a Pocket PC app quits — CERF BlankApp's "Exit" button calls it
/// and expects the `WM_DESTROY` that follows to reach its `WndProc`,
/// which is where its `PostQuitMessage` lives.
pub(super) fn destroy_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(out) = send_timeout::destroy_on_owner(ctx)? {
        return Ok(out);
    }
    if let Some(outcome) = common_controls::resume(ctx)? {
        return Ok(outcome);
    }
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let mut pending = if let Some(index) = callback_frame_index(
        &ctx.kernel.window_destroy_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    ) {
        ctx.kernel.window_destroy_frames.remove(index)
    } else {
        let hwnd = ctx.arg_u32(0)?;
        if !ctx.kernel.window_classes.contains_key(&hwnd) && ctx.kernel.controls.get(hwnd).is_none()
        {
            set_thread_error(ctx, 1400);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        fn collect(
            kernel: &KernelState,
            hwnd: u32,
            windows: &mut Vec<u32>,
            messages: &mut std::collections::VecDeque<(u32, u32)>,
        ) {
            if windows.contains(&hwnd) || windows.len() >= 4096 {
                return;
            }
            windows.push(hwnd);
            messages.push_back((hwnd, WM_DESTROY));
            let mut children = kernel.controls.children_of(hwnd);
            children.extend(
                kernel
                    .window_parents
                    .iter()
                    .filter_map(|(h, p)| (*p == hwnd).then_some(*h)),
            );
            children.sort_unstable();
            children.dedup();
            for child in children {
                collect(kernel, child, windows, messages);
            }
            messages.push_back((hwnd, 0x82)); // WM_NCDESTROY follows child teardown
        }
        let mut windows = Vec::new();
        let mut notifications = std::collections::VecDeque::new();
        collect(ctx.kernel, hwnd, &mut windows, &mut notifications);
        pocket_kernel::WindowDestroyFrame {
            thread: ctx.kernel.current_thread,
            thunk: ctx.thunk.thunk_va,
            frame: GuestCallFrame {
                args: [hwnd, ctx.arg_u32(1)?, ctx.arg_u32(2)?, ctx.arg_u32(3)?],
                sp,
                lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            },
            notifications,
            windows,
        }
    };
    while let Some((hwnd, message)) = pending.notifications.pop_front() {
        if message == WM_DESTROY
            && ctx
                .kernel
                .controls
                .get(hwnd)
                .is_some_and(|c| c.class == ControlClass::TreeView && !c.tree.items.is_empty())
        {
            if let Some(outcome @ DispatchOutcome::JumpTo(_)) = common_controls::dispatch(
                ctx,
                hwnd,
                0x1101,
                0,
                pocket_kernel::controls::common::TREE_ROOT,
                true,
            )? {
                pending.notifications.push_front((hwnd, message));
                ctx.kernel.window_destroy_frames.push(pending);
                return Ok(outcome);
            }
        }
        // MFC changes its procedure during WM_NCDESTROY; resolve each call live.
        let proc = ctx.kernel.window_procs.get(&hwnd).copied().unwrap_or(0);
        if proc == 0 {
            continue;
        }
        prepare_window_callback(ctx.cpu, ctx.thunk.thunk_va, [hwnd, message, 0, 0])?;
        ctx.kernel.window_destroy_frames.push(pending);
        return Ok(DispatchOutcome::JumpTo(proc));
    }
    for hwnd in &pending.windows {
        discard_window_metadata(ctx, hwnd)?;
    }
    // A modal procedure can destroy its HWND instead of calling EndDialog.
    // Wait for WM_NCDESTROY and metadata retirement before marking the pump
    // complete. The pump restores the guest frame when the procedure returns.
    // Do not assume the last clicked button was accepted or replace an
    // explicit result set by a callback during teardown.
    let mut modal = ctx.kernel.modal_dialog.as_mut();
    while let Some(dialog) = modal {
        if pending.windows.contains(&dialog.hwnd) {
            dialog.result.get_or_insert(0);
        }
        modal = dialog.parent.as_deref_mut();
    }
    for (r, v) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(pending.frame.args)
    {
        ctx.cpu.write_reg(r, v)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, pending.frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, pending.frame.lr)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(crate) fn prepare_destroy_unwind(
    ctx: &CallCtx<'_>,
    sp: u32,
) -> Result<DestroyUnwind, KernelError> {
    let thread = ctx.kernel.current_thread;
    let mut completed = Vec::new();
    for frame in ctx
        .kernel
        .window_destroy_frames
        .iter()
        .filter(|f| f.thread == thread && f.frame.sp <= sp)
    {
        let mut seen = std::collections::HashSet::new();
        if frame.windows.iter().any(|hwnd| !seen.insert(*hwnd))
            || frame.notifications.iter().any(|(h, _)| !seen.contains(h))
        {
            return Err(KernelError::Dispatch(
                "Invalid DestroyWindow exceptional owner".into(),
            ));
        }
        for hwnd in &frame.windows {
            if !frame
                .notifications
                .iter()
                .any(|(h, msg)| h == hwnd && *msg == 0x82)
                && !completed.contains(hwnd)
            {
                completed.push(*hwnd);
            }
        }
    }
    Ok(DestroyUnwind {
        thread,
        sp,
        completed,
    })
}

pub(crate) fn apply_destroy_unwind(
    ctx: &mut CallCtx<'_>,
    plan: DestroyUnwind,
) -> Result<(), KernelError> {
    for hwnd in plan.completed {
        discard_window_metadata(ctx, &hwnd)?;
    }
    ctx.kernel
        .window_destroy_frames
        .retain(|f| f.thread != plan.thread || f.frame.sp > plan.sp);
    Ok(())
}

pub(super) fn retire_window_system_owners(
    ctx: &mut CallCtx<'_>,
    windows: &[u32],
) -> Result<(), KernelError> {
    ctx.kernel.retire_window_system_owners(windows)
}

pub(super) fn discard_window_metadata(
    ctx: &mut CallCtx<'_>,
    hwnd: &u32,
) -> Result<(), KernelError> {
    let retired = ctx.kernel.window_retirement_tree(&[*hwnd]);
    ctx.kernel.retire_window_system_owners(&retired)?;
    for child in retired.into_iter().rev() {
        if window_is_visible(ctx.kernel, child) {
            system_sound::window_event(
                ctx.kernel,
                child,
                pocket_kernel::system_sound::SystemEvent::Close,
            );
        }
        ctx.kernel.discard_one_window_metadata(&child);
    }
    Ok(())
}

pub(super) fn find_window_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if crate::shell_keyboard::find(ctx)? {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::shell_keyboard::HWND,
        ));
    }

    if ctx.kernel.window_aux.classic.enabled {
        let class = ctx.arg_u32(0)?;
        let title = ctx.arg_u32(1)?;
        let class = if class == 0 {
            None
        } else if class <= 0xffff {
            let Some(class) = registered_class_atom_name(ctx.kernel, class) else {
                return Ok(DispatchOutcome::ReturnedR0(0));
            };
            Some(class)
        } else {
            Some(String::from_utf16_lossy(&read_wstr(ctx, class, 256)?))
        };
        let title = if title == 0 {
            None
        } else {
            Some(String::from_utf16_lossy(&read_wstr(ctx, title, 1024)?))
        };
        let mut windows: Vec<_> = ctx
            .kernel
            .window_classes
            .keys()
            .copied()
            .filter(|hwnd| {
                ctx.kernel
                    .window_styles
                    .get(hwnd)
                    .is_none_or(|s| s.0 & 0x4000_0000 == 0)
            })
            .collect();
        windows.sort_unstable();
        let hwnd = windows
            .into_iter()
            .find(|hwnd| {
                class
                    .as_ref()
                    .is_none_or(|class| ctx.kernel.window_classes[hwnd].eq_ignore_ascii_case(class))
                    && title.as_ref().is_none_or(|title| {
                        ctx.kernel
                            .window_titles
                            .get(hwnd)
                            .is_some_and(|text| text.to_lowercase() == title.to_lowercase())
                    })
            })
            .unwrap_or(0);
        return Ok(DispatchOutcome::ReturnedR0(hwnd));
    }

    // Pocket PC games call FindWindowW on their own class to detect a
    // prior instance of themselves. We always say "no prior instance"
    // so the game proceeds with normal startup.
    Ok(DispatchOutcome::ReturnedR0(0))
}

/// Synchronous and queued messages share the same HWND procedure identity.
pub(super) fn message_window_proc(kernel: &KernelState, hwnd: u32) -> u32 {
    kernel
        .window_procs
        .get(&hwnd)
        .copied()
        .or_else(|| builtin_window_proc(kernel, hwnd))
        .unwrap_or_else(|| {
            // Legacy single-window callers have no per-HWND table. Once real
            // windows exist, an unbound synthetic owner must not inherit the
            // latest application's procedure. SimCity's modal EnableWindow
            // otherwise enters its MFC dispatcher without an attached CWnd.
            if hwnd == FAKE_HWND && kernel.window_procs.is_empty() {
                kernel.wnd_proc
            } else {
                0
            }
        })
}

fn default_proc_export(kernel: &KernelState) -> u32 {
    kernel
        .dynamic_exports
        .values()
        .find_map(|exports| exports.get("DefWindowProcW").copied())
        .unwrap_or(0)
}

pub(super) fn builtin_window_proc(kernel: &KernelState, hwnd: u32) -> Option<u32> {
    kernel.controls.get(hwnd)?;
    // Use a real mapped HLE entry point: MFC saves this value as its
    // superclass procedure and later invokes it via CallWindowProcW.
    Some(default_proc_export(kernel))
}

// SetWindowLongW must return exactly the procedure or user data that
// GetWindowLongW would have read before the change, including explicit zero.
fn window_long_proc(kernel: &KernelState, hwnd: u32) -> u32 {
    kernel
        .window_procs
        .get(&hwnd)
        .copied()
        .or_else(|| {
            kernel
                .window_classes
                .get(&hwnd)
                .and_then(|class| window_class_info(kernel, class).map(|(procedure, _)| procedure))
        })
        .or_else(|| builtin_window_proc(kernel, hwnd))
        .unwrap_or(kernel.wnd_proc)
}
fn window_long_userdata(kernel: &KernelState, hwnd: u32) -> u32 {
    kernel
        .window_userdata
        .get(&hwnd)
        .copied()
        .unwrap_or(if hwnd == FAKE_HWND {
            kernel.window_user_data
        } else {
            0
        })
}

#[cfg(test)]
mod window_long_tests {
    use super::*;

    #[test]
    fn explicit_zero_overrides_class_and_legacy_window_defaults() {
        let mut k = pocket_kernel::test_support::fresh_kernel();
        k.wnd_proc = 10;
        k.window_user_data = 20;
        assert_eq!(window_long_proc(&k, FAKE_HWND), 10);
        assert_eq!(window_long_userdata(&k, FAKE_HWND), 20);
        assert_eq!(window_long_userdata(&k, 42), 0);
        k.window_classes.insert(FAKE_HWND, "Example".into());
        k.window_class_procs.insert("EXAMPLE".into(), 30);
        assert_eq!(window_long_proc(&k, FAKE_HWND), 30);
        k.window_procs.insert(FAKE_HWND, 0);
        k.window_userdata.insert(FAKE_HWND, 0);
        assert_eq!(window_long_proc(&k, FAKE_HWND), 0);
        assert_eq!(window_long_userdata(&k, FAKE_HWND), 0);
    }
}

/// SetWindowLongW returns the previous value and retains per-HWND procedures,
/// including a subclass's real superclass procedure.
pub(super) fn set_window_long_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if !window_exists(ctx.kernel, hwnd) && !ctx.kernel.window_rects.contains_key(&hwnd) {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let n_index = ctx.arg_u32(1)? as i32;
    let new_long = ctx.arg_u32(2)?;
    let previous = if n_index >= 0 {
        ctx.kernel
            .window_extra
            .insert((hwnd, n_index), new_long)
            .unwrap_or(0)
    } else if n_index == -12 {
        if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
            std::mem::replace(&mut child.id, new_long)
        } else {
            ctx.kernel.window_ids.insert(hwnd, new_long).unwrap_or(0)
        }
    } else if n_index == -4 {
        let previous = window_long_proc(ctx.kernel, hwnd);
        log::debug!("SetWindowLongW(GWL_WNDPROC) hwnd=0x{hwnd:08x} WndProc=0x{new_long:08x} (previous=0x{previous:08x})");
        if hwnd == FAKE_HWND {
            ctx.kernel.wnd_proc = new_long;
        }
        ctx.kernel.window_procs.insert(hwnd, new_long);
        if previous != new_long {
            ctx.kernel.previous_window_adapters.remove(&hwnd);
            // Preserve a non-executable adapter for forwarding. Ordinary
            // executable window procedures need no special handling.
            if previous != 0
                && ctx
                    .cpu
                    .check_guest_access(previous, 1, pocket_cpu::Prot::EXEC)
                    .is_err()
            {
                ctx.kernel.previous_window_adapters.insert(hwnd, previous);
            }
        }
        previous
    } else if n_index == -21 {
        let previous = window_long_userdata(ctx.kernel, hwnd);
        if hwnd == FAKE_HWND {
            ctx.kernel.window_user_data = new_long;
        }
        ctx.kernel.window_userdata.insert(hwnd, new_long);
        log::debug!("SetWindowLongW(GWL_USERDATA)=0x{new_long:08x} (previous=0x{previous:08x})");
        previous
    } else if n_index == -16 || n_index == -20 {
        if n_index == -16 {
            if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
                child.visible = new_long & 0x1000_0000 != 0;
                child.enabled = new_long & 0x0800_0000 == 0;
                return Ok(DispatchOutcome::ReturnedR0(std::mem::replace(
                    &mut child.style,
                    new_long,
                )));
            }
        }
        if n_index == -16 {
            ctx.kernel
                .window_visibility
                .insert(hwnd, new_long & 0x1000_0000 != 0);
        }
        let entry = ctx.kernel.window_styles.entry(hwnd).or_insert((0, 0));
        let slot = if n_index == -16 {
            &mut entry.0
        } else {
            &mut entry.1
        };
        let previous = std::mem::replace(slot, new_long);
        if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
            panel.set_caption_styles(entry.0, entry.1);
            repaint_controls(ctx);
        }
        previous
    } else {
        0
    };
    if matches!(n_index, -4 | -16) {
        ctx.kernel.publish_broadcast_window(hwnd);
    }
    Ok(DispatchOutcome::ReturnedR0(previous))
}

/// `LONG GetWindowLongW(HWND hWnd, int nIndex)` — return `0` for
/// every slot we don't track (the documented return when never set).
pub(super) fn get_window_long_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let n_index = ctx.arg_u32(1)? as i32;
    if let Some((_, window)) = ctx
        .kernel
        .shell_registration
        .taskbar_windows
        .foreign
        .get(&hwnd)
    {
        let value = match n_index {
            -16 => window.style,
            -20 => window.extended_style,
            _ => 0,
        };
        return Ok(DispatchOutcome::ReturnedR0(value));
    }
    if !window_exists(ctx.kernel, hwnd) && !ctx.kernel.window_rects.contains_key(&hwnd) {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let v = if n_index >= 0 {
        ctx.kernel
            .window_extra
            .get(&(hwnd, n_index))
            .copied()
            .unwrap_or(0)
    } else if n_index == -12 {
        ctx.kernel
            .controls
            .get(hwnd)
            .map(|c| c.id)
            .or_else(|| ctx.kernel.window_ids.get(&hwnd).copied())
            .unwrap_or(0)
    } else if n_index == -4 {
        window_long_proc(ctx.kernel, hwnd)
    } else if n_index == -21 {
        window_long_userdata(ctx.kernel, hwnd)
    } else if n_index == -16 || n_index == -20 {
        if n_index == -16 {
            ctx.kernel
                .controls
                .get(hwnd)
                .map(|child| child.style)
                .or_else(|| ctx.kernel.window_styles.get(&hwnd).map(|values| values.0))
                .unwrap_or(0)
        } else {
            ctx.kernel
                .window_styles
                .get(&hwnd)
                .map_or(0, |values| values.1)
        }
    } else {
        0
    };
    Ok(DispatchOutcome::ReturnedR0(v))
}

/// `BOOL SetDlgItemTextW(HWND hDlg, int nIDDlgItem, LPCWSTR lpString)` —
/// Solitaire uses it to refresh the score / time labels on its status
/// dialog. We draw no real controls, so log the text and report success.
pub(super) fn set_dlg_item_text_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_control_notify(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let id = ctx.arg_u32(1)?;
    let p = ctx.arg_u32(2)?;
    let text = if p != 0 {
        String::from_utf16_lossy(&read_wstr(ctx, p, 256).unwrap_or_default())
            .trim_end_matches('\0')
            .to_string()
    } else {
        String::new()
    };
    if let Some(child) = ctx.kernel.controls.by_id(hwnd, id) {
        let child_hwnd = child.hwnd;
        ctx.cpu.write_reg(ArmReg::R0, child_hwnd)?;
        ctx.cpu.write_reg(ArmReg::R1, 0x0c)?;
        ctx.cpu.write_reg(ArmReg::R2, 0)?;
        ctx.cpu.write_reg(ArmReg::R3, p)?;
        return send_message_w(ctx);
    }
    log::debug!("SetDlgItemTextW(id={id}, {text:?})");
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL SetWindowTextW(HWND hWnd, LPCWSTR lpString)` — Pocket PC
/// games (e.g. gspot) call this on every score update to refresh the
/// window's title-bar caption. Store the same caption read by the shell bar
/// and GetWindowText. Returns TRUE.
pub(super) fn set_window_text_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = resume_stateful_control(ctx)? {
        return Ok(outcome);
    }
    if let Some(outcome) = finish_control_notify(ctx)? {
        return Ok(outcome);
    }
    let hwnd = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    if ctx.kernel.controls.get(hwnd).is_some() {
        ctx.cpu.write_reg(ArmReg::R1, 0x0c)?;
        ctx.cpu.write_reg(ArmReg::R2, 0)?;
        ctx.cpu.write_reg(ArmReg::R3, p)?;
        return send_message_w(ctx);
    }
    let text = if p != 0 {
        String::from_utf16_lossy(&read_wstr(ctx, p, 256).unwrap_or_default())
            .trim_end_matches('\0')
            .to_string()
    } else {
        String::new()
    };
    set_control_text(ctx, hwnd, &text);
    log::debug!("SetWindowTextW(hwnd=0x{hwnd:08x}, {text:?})");
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL SetWindowTextA(HWND hWnd, LPCSTR lpString)` — ANSI variant.
pub(super) fn set_window_text_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let text = if p != 0 {
        read_cstr_string(ctx, p, 256).unwrap_or_default()
    } else {
        String::new()
    };
    set_control_text(ctx, hwnd, &text);
    log::debug!("SetWindowTextA(hwnd=0x{hwnd:08x}, {text:?})");
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Point a built-in control at new text and repaint it.
///
/// Nothing happens for a top-level window: that text is the title-bar
/// caption, which our shell-less framebuffer has nowhere to show.
pub(super) fn set_control_text(ctx: &mut CallCtx<'_>, hwnd: u32, text: &str) {
    if let Some(child) = ctx.kernel.controls.get_mut(hwnd) {
        child.text = text.to_string();
        child.edit.reset();
        choice_controls::sync_edit(ctx.kernel, hwnd);
        ctx.kernel.gdi.owner_draw_states.remove(&hwnd);
        ctx.kernel.gdi.list_paint_stamps.remove(&hwnd);
        ctx.kernel.gdi.dialog_backgrounds.remove(&hwnd);
        ctx.kernel.gdi.pending_window_erases.insert(hwnd);
        repaint_controls(ctx);
    } else if ctx.kernel.window_classes.contains_key(&hwnd) {
        ctx.kernel.window_titles.insert(hwnd, text.to_owned());
        if let Some(panel) = ctx.kernel.controls.panel_mut(hwnd) {
            if panel.caption.is_some() {
                panel.caption = Some(text.to_owned());
            }
        }
    }
}

/// `int GetWindowTextW(HWND hWnd, LPWSTR lpString, int nMaxCount)`.
///
/// A control hands back the text it holds — for an `EDIT` that is
/// whatever the user typed, which is the whole point of a working input
/// field. Native windows return their guest-supplied caption.
pub(super) fn get_window_text_length_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    // MFC sizes CString's buffer from this result before GetWindowTextW.
    // A constant zero reduced every address search to an empty string.
    let length = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.window_text())
        .or_else(|| ctx.kernel.window_titles.get(&hwnd).map(String::as_str))
        .or_else(|| {
            ctx.kernel
                .shell_registration
                .taskbar_windows
                .foreign
                .get(&hwnd)
                .map(|(_, w)| w.title.as_str())
        })
        .map_or(0, |text| text.encode_utf16().count());
    Ok(DispatchOutcome::ReturnedR0(length as u32))
}

pub(super) fn get_window_text_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    if p == 0 || n == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let text = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.window_text().to_owned())
        .or_else(|| ctx.kernel.window_titles.get(&hwnd).cloned())
        .or_else(|| {
            ctx.kernel
                .shell_registration
                .taskbar_windows
                .foreign
                .get(&hwnd)
                .map(|(_, w)| w.title.clone())
        })
        .unwrap_or_default();
    // Reserve one unit for the terminator, as the real API does.
    let room = (n as usize).saturating_sub(1);
    let units: Vec<u16> = text.encode_utf16().take(room).collect();
    let mut bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    bytes.extend_from_slice(&[0u8, 0u8]);
    let _ = ctx.cpu.write_mem(p, &bytes);
    Ok(DispatchOutcome::ReturnedR0(units.len() as u32))
}

pub(super) fn write_rect(
    ctx: &mut CallCtx<'_>,
    rect_ptr: u32,
    w: i32,
    h: i32,
) -> Result<(), KernelError> {
    if rect_ptr == 0 {
        return Ok(());
    }
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&0i32.to_le_bytes()); // left
    buf[4..8].copy_from_slice(&0i32.to_le_bytes()); // top
    buf[8..12].copy_from_slice(&w.to_le_bytes()); // right
    buf[12..16].copy_from_slice(&h.to_le_bytes()); // bottom
    ctx.cpu.write_mem(rect_ptr, &buf)?;
    Ok(())
}

pub(super) fn get_class_name_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let buffer = ctx.arg_u32(1)?;
    let capacity = ctx.arg_u32(2)?.min(256) as usize;
    let name = ctx
        .kernel
        .window_classes
        .get(&hwnd)
        .cloned()
        .or_else(|| {
            ctx.kernel.controls.get(hwnd).map(|c| {
                match c.class {
                    ControlClass::Button => "BUTTON",
                    ControlClass::Edit => "EDIT",
                    ControlClass::Static => "STATIC",
                    ControlClass::ListView => "SysListView32",
                    ControlClass::TrackBar => "msctls_trackbar32",
                    ControlClass::Progress => "msctls_progress32",
                    ControlClass::ListBox => "LISTBOX",
                    ControlClass::ComboBox => "COMBOBOX",
                    ControlClass::Toolbar => "ToolbarWindow32",
                    ControlClass::ScrollBar => "SCROLLBAR",
                    ControlClass::UpDown => "msctls_updown32",
                    ControlClass::TreeView => "SysTreeView32",
                    ControlClass::Header => "SysHeader32",
                    ControlClass::StatusBar => "msctls_statusbar32",
                    ControlClass::Rebar => "ReBarWindow32",
                    ControlClass::Tab => "SysTabControl32",
                }
                .to_string()
            })
        })
        .unwrap_or_default();
    let utf16: Vec<u16> = name
        .encode_utf16()
        .take(capacity.saturating_sub(1))
        .collect();
    let mut bytes = vec![0u8; capacity.saturating_mul(2)];
    for (i, ch) in utf16.iter().enumerate() {
        bytes[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
    }
    if buffer != 0 && !bytes.is_empty() {
        ctx.cpu.write_mem(buffer, &bytes)?;
    }
    Ok(DispatchOutcome::ReturnedR0(utf16.len() as u32))
}

pub(super) fn screen_dims(ctx: &CallCtx<'_>) -> (u32, u32) {
    ctx.kernel.user_screen_size()
}

pub(super) fn window_from_point(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let (x, y) = (ctx.arg_u32(0)? as i32, ctx.arg_u32(1)? as i32);
    Ok(DispatchOutcome::ReturnedR0(
        pointer_window_at(ctx.kernel, x, y).unwrap_or(0),
    ))
}

pub(super) fn window_client_size(kernel: &KernelState, hwnd: u32) -> Option<(i32, i32)> {
    kernel.window_client_size(hwnd)
}

pub(super) fn window_thread(kernel: &KernelState, hwnd: u32) -> usize {
    kernel.window_threads.get(&hwnd).copied().unwrap_or(0)
}

pub(super) fn get_client_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // GetClientRect(hWnd, lpRect) -> BOOL. A control's client rect is
    // its own size with the origin at zero, not the whole screen — and a
    // dialog's is its window less the border and caption, which is what
    // a DialogProc laying itself out asks for.
    let hwnd = ctx.arg_u32(0)?;
    let lp_rect = ctx.arg_u32(1)?;
    let Some((w, h)) = window_client_size(ctx.kernel, hwnd) else {
        write_rect(ctx, lp_rect, 0, 0)?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    write_rect(ctx, lp_rect, w, h)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn equal_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let a = ctx.arg_u32(0)?;
    let b = ctx.arg_u32(1)?;
    Ok(DispatchOutcome::ReturnedR0(
        match (ctx.cpu.read_mem(a, 16), ctx.cpu.read_mem(b, 16)) {
            (Ok(a), Ok(b)) => u32::from(a == b),
            _ => 0,
        },
    ))
}

pub(super) fn get_window_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.refresh_control_visibility();
    let hwnd = ctx.arg_u32(0)?;
    let lp_rect = ctx.arg_u32(1)?;
    // A control's window rect is where it sits on screen, which for a
    // control inside a dialog means through its panel's origin.
    let rect = ctx
        .kernel
        .controls
        .screen_rect(hwnd)
        .or_else(|| ctx.kernel.native_window_screen_rect(hwnd));
    if let Some((x, y, w, h)) = rect {
        if lp_rect != 0 {
            let mut buf = [0u8; 16];
            buf[0..4].copy_from_slice(&x.to_le_bytes());
            buf[4..8].copy_from_slice(&y.to_le_bytes());
            buf[8..12].copy_from_slice(&(x + w).to_le_bytes());
            buf[12..16].copy_from_slice(&(y + h).to_le_bytes());
            ctx.cpu.write_mem(lp_rect, &buf)?;
        }
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let (w, h) = screen_dims(ctx);
    write_rect(ctx, lp_rect, w as i32, h as i32)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) const FAKE_ICON: u32 = 0xDEAD_1C01;

pub(super) const FAKE_TIMER_BASE: u32 = 0xDEAD_7100;

pub(super) fn load_icon_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    images::load_icon(ctx)
}

// ---------- RECT helpers ----------
fn rect_load(ctx: &mut CallCtx<'_>, p: u32) -> Result<(i32, i32, i32, i32), KernelError> {
    let bytes = ctx.cpu.read_mem(p, 16)?;
    let l = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let t = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let r = i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let b = i32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    Ok((l, t, r, b))
}

fn rect_store(
    ctx: &mut CallCtx<'_>,
    p: u32,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
) -> Result<(), KernelError> {
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(&l.to_le_bytes());
    buf[4..8].copy_from_slice(&t.to_le_bytes());
    buf[8..12].copy_from_slice(&r.to_le_bytes());
    buf[12..16].copy_from_slice(&b.to_le_bytes());
    ctx.cpu.write_mem(p, &buf)?;
    Ok(())
}

pub(super) fn set_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let l = ctx.arg_u32(1)? as i32;
    let t = ctx.arg_u32(2)? as i32;
    let r = ctx.arg_u32(3)? as i32;
    let b = ctx.arg_u32(4)? as i32;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    rect_store(ctx, p, l, t, r, b)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn set_rect_empty(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    rect_store(ctx, p, 0, 0, 0, 0)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn copy_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src = ctx.arg_u32(1)?;
    if dst == 0 || src == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let bytes = ctx.cpu.read_mem(src, 16)?;
    ctx.cpu.write_mem(dst, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL IntersectRect(LPRECT lprcDst, const RECT *lprcSrc1, const RECT *lprcSrc2)`
///
/// Solitaire calls this ~900 times per paint pass to clip each card
/// rectangle against the update region. Leaving it unimplemented
/// returns `r0 = 0` ("rectangles do not intersect") *and* never fills
/// `lprcDst`, so the game concludes there is nothing to redraw and
/// skips the blit for every card.
pub(super) fn intersect_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src1 = ctx.arg_u32(1)?;
    let src2 = ctx.arg_u32(2)?;
    if dst == 0 || src1 == 0 || src2 == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (l1, t1, r1, b1) = rect_load(ctx, src1)?;
    let (l2, t2, r2, b2) = rect_load(ctx, src2)?;
    let l = l1.max(l2);
    let t = t1.max(t2);
    let r = r1.min(r2);
    let b = b1.min(b2);
    // Win32 zeroes the destination when the intersection is empty.
    if l >= r || t >= b {
        rect_store(ctx, dst, 0, 0, 0, 0)?;
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    rect_store(ctx, dst, l, t, r, b)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// `BOOL UnionRect(LPRECT lprcDst, const RECT *lprcSrc1, const RECT *lprcSrc2)`
///
/// The bounding box of both sources, ignoring empty ones.
pub(super) fn union_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(0)?;
    let src1 = ctx.arg_u32(1)?;
    let src2 = ctx.arg_u32(2)?;
    if dst == 0 || src1 == 0 || src2 == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let a = rect_load(ctx, src1)?;
    let b = rect_load(ctx, src2)?;
    let empty = |(l, t, r, b): (i32, i32, i32, i32)| l >= r || t >= b;
    let out = match (empty(a), empty(b)) {
        (true, true) => {
            rect_store(ctx, dst, 0, 0, 0, 0)?;
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
        (true, false) => b,
        (false, true) => a,
        (false, false) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    };
    rect_store(ctx, dst, out.0, out.1, out.2, out.3)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn inflate_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (l, t, r, b) = rect_load(ctx, p)?;
    rect_store(
        ctx,
        p,
        l.wrapping_sub(dx),
        t.wrapping_sub(dy),
        r.wrapping_add(dx),
        b.wrapping_add(dy),
    )?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn offset_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let dx = ctx.arg_u32(1)? as i32;
    let dy = ctx.arg_u32(2)? as i32;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (l, t, r, b) = rect_load(ctx, p)?;
    rect_store(ctx, p, l + dx, t + dy, r + dx, b + dy)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn pt_in_rect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let x = ctx.arg_u32(1)? as i32;
    let y = ctx.arg_u32(2)? as i32;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (l, t, r, b) = rect_load(ctx, p)?;
    let inside = (x >= l && x < r && y >= t && y < b) as u32;
    Ok(DispatchOutcome::ReturnedR0(inside))
}

pub(super) fn is_rect_empty(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    let (l, t, r, b) = rect_load(ctx, p)?;
    Ok(DispatchOutcome::ReturnedR0(if l >= r || t >= b {
        1
    } else {
        0
    }))
}

pub(crate) fn window_class_info(
    kernel: &KernelState,
    class_name: &str,
) -> Option<(u32, Option<ControlClass>)> {
    let wnd_proc = kernel
        .window_class_procs
        .iter()
        .find_map(|(registered, proc)| {
            registered.eq_ignore_ascii_case(class_name).then_some(*proc)
        });
    let control = ControlClass::from_class_name(class_name).or_else(|| {
        kernel
            .window_class_controls
            .iter()
            .find_map(|(name, control)| name.eq_ignore_ascii_case(class_name).then_some(*control))
    });
    let builtin_proc = default_proc_export(kernel);
    Some((wnd_proc.or_else(|| control.map(|_| builtin_proc))?, control))
}

pub(super) fn get_class_info_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let _instance = ctx.arg_u32(0)?;
    let name_ptr = ctx.arg_u32(1)?;
    let info = ctx.arg_u32(2)?;
    if name_ptr == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let class_name = if name_ptr <= 0xffff {
        let Some(name) = registered_class_atom_name(ctx.kernel, name_ptr) else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        name
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, name_ptr, 128)?)
            .trim_end_matches('\0')
            .to_string()
    };
    let Some((wnd_proc, control)) = window_class_info(ctx.kernel, &class_name) else {
        log::debug!("GetClassInfoW({class_name:?}) -> not registered");
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // Chopper Fight and Mini-Dogfight probe private classes before registration;
    // a false success skips RegisterClassW and leaves windows without a WndProc.
    if info != 0 {
        let mut wnd_class = [0u8; 40];
        wnd_class[4..8].copy_from_slice(&wnd_proc.to_le_bytes());
        wnd_class[16..20].copy_from_slice(&FAKE_MODULE_HANDLE.to_le_bytes());
        wnd_class[36..40].copy_from_slice(&name_ptr.to_le_bytes());
        for (index, offset) in [
            (-26, 0),
            (-24, 4),
            (-20, 8),
            (-18, 12),
            (-16, 16),
            (-14, 20),
            (-12, 24),
            (-10, 28),
            (-8, 32),
        ] {
            if let Some(value) = ctx
                .kernel
                .gdi
                .class_values
                .get(&(class_name.to_lowercase(), index))
            {
                wnd_class[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        ctx.cpu.write_mem(info, &wnd_class)?;
        if let Some(kind) = control {
            ctx.kernel
                .control_class_prototypes
                .insert((ctx.kernel.current_thread, info), kind);
        }
    }
    log::debug!("GetClassInfoW({class_name:?}) -> WndProc=0x{wnd_proc:08x}");
    Ok(DispatchOutcome::ReturnedR0(1))
}

/// Shared modeled HWND identity, including legacy system/primary window IDs.
pub(crate) fn window_exists(kernel: &KernelState, hwnd: u32) -> bool {
    // Finite legacy system aliases remain modeled windows. An address inside
    // a dynamic HWND range is only a namespace, not proof of a live object:
    // retired child/native handles must not keep filtered message pumps alive.
    matches!(
        hwnd,
        FAKE_HWND | FAKE_DIALOG_HWND | FAKE_MODAL_HWND | FAKE_DESKTOP_HWND | FAKE_STATUSBAR_HWND
    ) || kernel.window_classes.contains_key(&hwnd)
        || kernel.controls.get(hwnd).is_some()
        || kernel.controls.panel(hwnd).is_some()
}

pub(super) fn is_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .shell_registration
        .taskbar_windows
        .foreign
        .contains_key(&hwnd)
    {
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    Ok(DispatchOutcome::ReturnedR0(u32::from(window_exists(
        ctx.kernel, hwnd,
    ))))
}

// ---------- Window helpers -----------------------------------------
pub(crate) const FAKE_DESKTOP_HWND: u32 = pocket_kernel::taskbar::SYNTHETIC_DESKTOP;

pub(super) fn get_desktop_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // The native shell registers its real desktop HWND. Identity comparisons
    // must agree with GetWindow; a second synthetic desktop breaks shell help
    // routing and other operations that distinguish the desktop from an app.
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .shell_registration
            .desktop
            .unwrap_or(FAKE_DESKTOP_HWND),
    ))
}

pub(super) fn active_window(kernel: &KernelState) -> u32 {
    if kernel.active_window != 0 || kernel.pocket_pc_minimized() {
        kernel.active_window
    } else {
        FAKE_HWND
    }
}

// Activation belongs to the top-level window, independently of its focused
// child. MFC uses this API while walking dialog and keyboard ownership.
pub(super) fn get_active_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(active_window(ctx.kernel)))
}

pub(super) fn get_foreground_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(hwnd) = ctx.kernel.shell_registration.taskbar_windows.foreground {
        return Ok(DispatchOutcome::ReturnedR0(hwnd));
    }
    get_active_window(ctx)
}

pub(crate) fn focus_belongs_to_window(kernel: &KernelState, focus: u32, active: u32) -> bool {
    if active == 0 {
        return true;
    }
    let mut current = focus;
    for _ in 0..64 {
        if current == active {
            return true;
        }
        current = if let Some(child) = kernel.controls.get(current) {
            child.parent
        } else if kernel
            .window_styles
            .get(&current)
            .is_some_and(|s| s.0 & 0x4000_0000 != 0)
        {
            kernel.window_parents.get(&current).copied().unwrap_or(0)
        } else {
            return false;
        };
        if current == 0 {
            return false;
        }
    }
    false
}

pub(super) fn focus_belongs_to_active(kernel: &KernelState, focus: u32) -> bool {
    focus_belongs_to_window(kernel, focus, kernel.active_window)
}
/// PostKeybdMessage explicitly addresses the active guest window. Its
/// characters take the same queue as other posted WinCE messages.
pub fn post_desktop_character(kernel: &mut KernelState, character: char) {
    const WM_CHAR: u32 = 0x0102;
    let target = input_window(kernel);
    if target != 0 && kernel.posted_messages.len() < 16384 {
        kernel
            .posted_messages
            .push_back((target, WM_CHAR, character as u32, 1));
    }
}

pub(super) fn input_window(kernel: &KernelState) -> u32 {
    let focus = active_dialog_focus(kernel).unwrap_or(kernel.controls.focus);
    // MSG.hwnd names the focused control even when its procedure is
    // implemented by the host. MFC walks this child-parent chain during
    // PreTranslateMessage; targeting the top-level window skips the
    // child dialog's console shortcuts (notably Navigator's Ctrl/Back).
    if focus_belongs_to_active(kernel, focus) {
        let mut target = focus;
        for _ in 0..64 {
            if (kernel.window_procs.contains_key(&target) || kernel.controls.get(target).is_some())
                && window_is_visible(kernel, target)
            {
                return target;
            }
            // A hidden focused control can still belong to the current
            // dialog (Navigator hides its result list on the name page).
            // Keep that page in MFC's PreTranslateMessage parent walk.
            // Jumping straight to the active sheet skips its Next shortcut.
            let parent = kernel
                .controls
                .get(target)
                .map(|c| c.parent)
                .or_else(|| kernel.window_parents.get(&target).copied());
            match parent {
                Some(parent) if parent != 0 && parent != target => target = parent,
                _ => break,
            }
        }
    }
    active_window(kernel)
}

/// Activating a top-level panel must keep its child dialogs above its
/// background. Ownership of another popup is not a child relationship.
pub(super) fn raise_window_panels(kernel: &mut KernelState, hwnd: u32) {
    if kernel.window_aux.classic.enabled
        || kernel
            .window_styles
            .get(&hwnd)
            .is_some_and(|s| s.0 & 0x4000_0000 == 0)
    {
        let top = kernel
            .window_styles
            .get(&hwnd)
            .is_some_and(|s| s.1 & 8 != 0);
        kernel
            .window_aux
            .classic
            .raise(hwnd, top, &kernel.window_styles);
    }
    let children: Vec<_> = kernel
        .controls
        .panel_handles()
        .filter(|child| *child != hwnd && focus_belongs_to_window(kernel, *child, hwnd))
        .collect();
    kernel.controls.raise_panel(hwnd);
    for child in children {
        kernel.controls.raise_panel(child);
    }
}

pub(super) fn set_active_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(activate_window(ctx, hwnd)))
}

fn activate_window(ctx: &mut CallCtx<'_>, hwnd: u32) -> u32 {
    let previous = active_window(ctx.kernel);
    if hwnd == FAKE_HWND && ctx.kernel.pocket_pc_minimized() {
        restore_pocket_pc(ctx.kernel, hwnd);
        return previous;
    }
    let style = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|c| c.style)
        .or_else(|| ctx.kernel.window_styles.get(&hwnd).map(|s| s.0));
    if style.is_some_and(|style| style & 0x4000_0000 != 0) {
        return 0;
    }
    if hwnd == 0 || ctx.kernel.window_procs.contains_key(&hwnd) {
        ctx.kernel.active_window = hwnd;
        if hwnd != 0 {
            raise_window_panels(ctx.kernel, hwnd);
            repaint_controls(ctx);
        }
    }
    previous
}

/// Apply a shell request in the process that owns the USER window.
pub fn activate_taskbar_window(kernel: &mut KernelState, hwnd: u32) -> bool {
    if !kernel.is_taskbar_application_window(hwnd) {
        return false;
    }
    if kernel.window_styles[&hwnd].0 & 0x20000000 != 0 {
        classic_window::show_state(kernel, hwnd, 0xf120);
    }
    kernel.active_window = hwnd;
    raise_window_panels(kernel, hwnd);
    kernel.composite_controls();
    true
}

pub(super) fn set_foreground_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let local_hwnd = if CLASSIC_HWND_RANGE.contains(&hwnd) {
        hwnd & !1
    } else {
        hwnd
    };
    let shell = &ctx.kernel.shell_registration;
    let target = shell
        .taskbar_windows
        .foreign
        .get(&(hwnd & !1))
        .map(|(pid, window)| (*pid, window.handle))
        .or_else(|| {
            // Explorer owns its folder windows itself. A foreground request
            // for a local taskbar window still needs the desktop compositor
            // to restore and raise it, just as for a separate process.
            shell.taskbar?;
            let identity = *shell.taskbar_notifications.handles.get(&local_hwnd)?;
            ctx.kernel
                .is_taskbar_application_window(local_hwnd)
                .then(|| (ctx.kernel.object_handles.process_id(), identity))
        });
    if let Some(target) = target {
        ctx.kernel
            .shell_registration
            .taskbar_notifications
            .activation = Some(target);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if pocket_kernel::taskbar::is_foreign_handle(hwnd & !1) {
        set_thread_error(ctx, 1400);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    activate_window(ctx, local_hwnd);
    Ok(DispatchOutcome::ReturnedR0(1))
}

pub(super) fn bring_window_to_top(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    ctx.kernel.controls.set_child_z_order(hwnd, 0);
    set_foreground_window(ctx)
}

pub(super) fn is_child_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let parent = ctx.arg_u32(0)?;
    let mut child = ctx.arg_u32(1)?;
    if parent == child || !window_exists(ctx.kernel, parent) || !window_exists(ctx.kernel, child) {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let mut visited = std::collections::HashSet::new();
    while visited.insert(child) && visited.len() <= 128 {
        let next = if let Some(control) = ctx.kernel.controls.get(child) {
            Some(control.parent)
        } else if ctx
            .kernel
            .window_styles
            .get(&child)
            .is_some_and(|(style, _)| style & 0x40000000 != 0)
        {
            ctx.kernel.window_parents.get(&child).copied()
        } else {
            None
        };
        let Some(next) = next.filter(|&h| h != 0) else {
            break;
        };
        if next == parent {
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
        child = next;
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(super) fn get_parent(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    // The desktop is the end of the parent chain. CoPilot's CWnd root
    // search otherwise repeats GetParent(desktop) forever after startup.
    if hwnd == 0 || hwnd == FAKE_DESKTOP_HWND {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let parent = ctx
        .kernel
        .controls
        .get(hwnd)
        .map(|child| child.parent)
        .or_else(|| ctx.kernel.window_parents.get(&hwnd).copied())
        .unwrap_or(FAKE_DESKTOP_HWND);
    Ok(DispatchOutcome::ReturnedR0(parent))
}

pub(super) fn get_dlg_ctrl_id(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    Ok(DispatchOutcome::ReturnedR0(
        ctx.kernel
            .controls
            .get(hwnd)
            .map(|c| c.id)
            .or_else(|| ctx.kernel.window_ids.get(&hwnd).copied())
            .unwrap_or(0),
    ))
}

pub(super) fn get_window(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let hwnd = ctx.arg_u32(0)?;
    let command = ctx.arg_u32(1)?;
    Ok(DispatchOutcome::ReturnedR0(related_window(
        ctx.kernel, hwnd, command,
    )))
}

pub(crate) fn related_window(kernel: &pocket_kernel::KernelState, hwnd: u32, command: u32) -> u32 {
    let parent = kernel
        .controls
        .get(hwnd)
        .map(|c| c.parent)
        .or_else(|| kernel.window_parents.get(&hwnd).copied());
    let children = |parent| {
        let mut result = kernel.controls.children_of(parent);
        let mut custom: Vec<_> = kernel
            .window_parents
            .iter()
            .filter(|(h, p)| {
                **p == parent
                    && **h != parent
                    && kernel
                        .window_styles
                        .get(h)
                        .is_some_and(|s| s.0 & 0x4000_0000 != 0)
            })
            .map(|(h, _)| *h)
            .collect();
        custom.sort_unstable();
        result.extend(custom);
        // A superclassed BUTTON has both a native WndProc and an OS control
        // backing. Enumerate its HWND once, or GW_HWNDNEXT cycles forever
        // through Navigator's MFC WM_INITIALUPDATE broadcast.
        let mut seen = std::collections::HashSet::new();
        result.retain(|hwnd| seen.insert(*hwnd));
        result
    };
    let top_level_order = || {
        let mut order = kernel.window_aux.classic.z_order.clone();
        let mut missing: Vec<_> = kernel
            .window_classes
            .keys()
            .copied()
            .filter(|hwnd| !order.contains(hwnd))
            .collect();
        missing.sort_unstable();
        order.extend(missing);
        order.retain(|hwnd| {
            kernel.window_classes.contains_key(hwnd)
                && kernel.controls.get(*hwnd).is_none()
                && kernel
                    .window_styles
                    .get(hwnd)
                    .is_some_and(|s| s.0 & 0x4000_0000 == 0)
        });
        // Keep the registered desktop below ordinary windows. Hidden windows
        // still belong to the sequence and are filtered by the caller.
        order.sort_by_key(|hwnd| !kernel.is_desktop_window(*hwnd));
        order.reverse();
        order
    };
    let result = match command {
        // CE callers can start at the desktop root without a window handle.
        5 if hwnd == 0 => top_level_order().first().copied(),
        5 => children(hwnd).first().copied(), // GW_CHILD
        4 => parent.filter(|_| {
            kernel
                .window_styles
                .get(&hwnd)
                .is_some_and(|s| s.0 & 0x4000_0000 == 0)
        }), // GW_OWNER
        0..=3 => {
            // CE6 Explorer's Help command walks past the taskbar to the next
            // visible top-level window. Restricting this to WS_CHILD siblings
            // returns NULL immediately and strands its native search loop.
            let top_level = kernel.controls.get(hwnd).is_none()
                && kernel
                    .window_styles
                    .get(&hwnd)
                    .is_some_and(|s| s.0 & 0x4000_0000 == 0);
            let siblings = if top_level {
                top_level_order()
            } else {
                parent.map(children).unwrap_or_default()
            };
            let neighbour = || {
                let index = siblings.iter().position(|h| *h == hwnd)?;
                match command {
                    0 => siblings.first().copied(),
                    1 => siblings.last().copied(),
                    2 => siblings.get(index + 1).copied(),
                    3 => index.checked_sub(1).and_then(|i| siblings.get(i).copied()),
                    _ => None,
                }
            };
            neighbour()
        }
        _ => None,
    }
    .unwrap_or(0);
    result
}

// _controlfp uses CRT bit positions, not the ARM FPSCR encoding.
pub(super) const FP_EXCEPTION_MASK: u32 = 0x0008_001f;

pub(super) const FP_ROUND_MASK: u32 = 0x0000_0300;

pub(super) const FP_DENORMAL_MASK: u32 = 0x0300_0000;

pub(super) const TIMER_MIN_PERIOD: u32 = 1;

pub(super) const TIMER_MAX_PERIOD: u32 = 65535;
