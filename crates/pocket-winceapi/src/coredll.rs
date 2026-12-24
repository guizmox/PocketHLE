//! WinCE `coredll.dll` registration and high-level emulation handlers.
//!
//! The dispatcher connects guest imports to kernel services, CRT routines,
//! windowing, graphics, and device APIs. Specialized modules own their
//! individual WinCE contracts.
//!
//! Some APIs return compatibility constants or placeholder handles. Use
//! guest call traces to identify when a title requires fuller behavior.
//! Compiler runtime helpers such as `__chkstk`, `_setjmp`, `longjmp`,
//! and `_except_handler3` follow the guest compiler's calling conventions.

mod local_reader;
#[path = "shell_execute.rs"]
mod shell_execute;
pub use shell_execute::shortcut_icon_target as resolve_ce_shortcut;

#[cfg(test)]
mod advanced_controls_tests;
mod caret;
#[cfg(test)]
mod ce_completion_tests;
mod ce_queries;
#[path = "coredll/choice_controls.rs"]
mod choice_controls;
mod classic_gdi;
mod classic_window;
#[path = "coredll/clipboard.rs"]
mod clipboard;
pub(crate) mod command_bar;
mod common_controls;
#[path = "coredll/control_color.rs"]
mod control_color;
mod control_items;
#[path = "coredll/coordinates.rs"]
mod coordinates;
mod crt_math;
mod crt_stdio;
#[path = "dialog_children.rs"]
mod dialog_children;
mod dialog_units;
#[path = "coredll/doc_list.rs"]
mod doc_list;
mod edit_messages;
#[cfg(test)]
mod edit_tests;
mod extended_decimal;
mod fibers;
mod file_dialog;
mod file_find;
#[path = "coredll/file_mapping.rs"]
mod file_mapping;
mod file_version;
mod focus;
mod format_message;
mod frame_drawing;
mod list_edit;
#[path = "coredll/list_paint.rs"]
mod list_paint;
mod list_sort;
pub(crate) mod menu_api;
#[path = "coredll/mixer.rs"]
mod mixer;
#[cfg(test)]
mod module_lifecycle_tests;
mod nls;
#[path = "coredll/nonlocal_return.rs"]
mod nonlocal_return;
pub(crate) mod paint_unwind;
#[path = "coredll/palette.rs"]
mod palette;
mod popup_menu;
mod progress;
#[cfg(test)]
mod recovery_tests;
mod registry_api;
#[path = "coredll/registry_enumeration.rs"]
mod registry_enumeration;
mod secure_crt;
pub(crate) mod send_timeout;
mod shell_registration;
pub(crate) mod status_control;
mod strsafe;
mod tab_control;
mod temporary_files;
mod time_api;
pub(crate) mod toolbar;
mod trackbar;
mod updown;
mod wave_out;
mod window_aux;
#[cfg(test)]
mod window_services_tests;
use pocket_cpu::regs::ArmReg;
use pocket_cpu::Prot;
use pocket_kernel::controls::{ControlAction, ControlClass, Controls};
use pocket_kernel::framebuffer::colorref_to_rgb565;
use pocket_kernel::gdi::{
    rop3, Surface, GDI_SCREEN_DC, STOCK_BLACK_BRUSH, STOCK_BLACK_PEN, STOCK_DEFAULT_BITMAP,
    STOCK_DKGRAY_BRUSH, STOCK_GRAY_BRUSH, STOCK_LTGRAY_BRUSH, STOCK_NULL_BRUSH, STOCK_NULL_PEN,
    STOCK_SYSTEM_FONT, STOCK_WHITE_BRUSH, STOCK_WHITE_PEN,
};
use pocket_kernel::handles::HandleObject;
use pocket_kernel::msgbox::MessageBox;
use pocket_kernel::{
    module_file_name, CreateStage, DispatchOutcome, GuestCallFrame, GuestThread, InputEvent,
    KernelError, KernelState, LoadedModule, ModalDialog, QsortFrame, VectorIterFrame,
    WaveCallbackKind, FAKE_CURRENT_PROCESS_HANDLE, FAKE_CURRENT_THREAD_HANDLE, HSS_MODULE_HANDLE,
    MODULE_REGION_END, MODULE_REGION_STRIDE, PROCESS_INSTANCE_HANDLE, SLOT_ALIAS_BASE,
    SYNTHETIC_FRAMEBUFFER_BASE, THREAD_EXIT_TRAMPOLINE_BASE,
};
use pocket_pe::{ResourceEntry, ResourceKey};

use crate::{CallCtx, WinCeDispatcher};

#[cfg(test)]
use crt_stdio::{crt_fileno, crt_setmode};
use crt_stdio::{open_cstr_path, read_stdio_bytes, read_stdio_raw, write_stdio_raw};
use file_find::wildcard_match;
pub(crate) use time_api::get_tick_count;
use time_api::monotonic_micros;
pub(crate) use wave_out::refresh_wave_loops;
use wave_out::{
    retire_completed_wave_buffers, service_wave_out, wave_out_enter_callback, MM_WOM_DONE,
};

/// Must stay identical to the `hInstance` the kernel hands the guest
/// entry point, otherwise `hInstance == GetModuleHandle(NULL)` checks
/// inside the game fail.
const FAKE_MODULE_HANDLE: u32 = PROCESS_INSTANCE_HANDLE;
pub(crate) const FAKE_HWND: u32 = 0xDEAD_0001;
/// Handle for the modeless dialog a title creates over its main window
/// through `CreateDialogIndirectParamW`. Deliberately distinct from
/// [`FAKE_HWND`]: Solitaire keeps the frame window and the board dialog
/// in two different globals and drives them independently — a shared
/// handle makes `GetWindowRect` on one return the other's geometry.
const FAKE_DIALOG_HWND: u32 = 0xDEAD_0002;
/// Handle for a *modal* dialog running under `DialogBoxIndirectParamW`.
///
/// Distinct from [`FAKE_DIALOG_HWND`] because a modal dialog is
/// routinely raised *over* a modeless one — Solitaire's Options dialog
/// goes up while its docked button strip is still on screen — and the
/// two sets of controls must not be mistaken for each other.
const FAKE_MODAL_HWND: u32 = 0xDEAD_0003;
/// Handle for the commctrl status bar docked to the bottom of the main
/// window (`CreateStatusWindow{A,W}`). The guest addresses it only
/// through `SendMessage`, and those `SB_*` messages must be consumed by
/// the control rather than trampolined into the app's own WndProc —
/// hence a handle distinct from `FAKE_HWND`.
pub const FAKE_STATUSBAR_HWND: u32 = 0xDEAD_0C01;
const INVALID_HANDLE_VALUE: u32 = 0xFFFF_FFFF;

// Classic USER handles remain distinct from the interprocess taskbar aliases
// and leave bit zero free for SetForegroundWindow.
const CLASSIC_HWND_RANGE: std::ops::Range<u32> = 0x67ff_0000..0x67ff_2000;
const PAINTSTRUCT_BYTES: u32 = 64;

pub(crate) mod console;
mod control_panel;
#[cfg(test)]
mod graphics_tests;
mod image_drag;
pub(crate) mod images;
mod imm_contexts;
mod keyboard_hook;
mod message_queue;
mod paint_presentation;
pub(crate) mod system_sound;
mod text_draw;
mod virtual_key;
mod window_graphics;
mod window_parent;
use imm_contexts::*;

mod pattern_brush;

mod audio_playback;
use audio_playback::*;

mod compiler_runtime;
pub(crate) use compiler_runtime::longjmp;
pub(crate) use compiler_runtime::setjmp;
use compiler_runtime::*;

mod control_dispatch;
pub(crate) use control_dispatch::repaint_controls;
pub(crate) use control_dispatch::resume_notify_builtin;
use control_dispatch::*;

mod crt_format;
pub(crate) use crt_format::format_general_float;
pub(crate) use crt_format::render_printf;
pub(crate) use crt_format::render_printf_values;
use crt_format::*;

mod crt_memory;
use crt_memory::*;

mod crt_strings;
pub(crate) use crt_strings::case_wide_unit;
pub(crate) use crt_strings::resume_tokenizer;
pub(crate) use crt_strings::suspend_tokenizer;
pub(crate) use crt_strings::wide_case_string;
use crt_strings::*;

mod device_io;
use device_io::*;

mod device_notifications;
use device_notifications::*;

// Callback handlers decode arguments through CallCtx, then save SP before LR.
// Popup menus supply their own translated arguments but share the return path.
pub(crate) fn capture_callback_frame(ctx: &mut CallCtx<'_>) -> Result<GuestCallFrame, KernelError> {
    Ok(GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        sp: ctx.cpu.read_reg(ArmReg::Sp)?,
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
    })
}

pub(super) fn restore_callback_frame(
    ctx: &mut CallCtx<'_>,
    frame: GuestCallFrame,
) -> Result<(), KernelError> {
    for (reg, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(frame.args)
    {
        ctx.cpu.write_reg(reg, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Sp, frame.sp)?;
    ctx.cpu.write_reg(ArmReg::Lr, frame.lr)?;
    Ok(())
}

mod dialogs;
pub(crate) use dialogs::dialog_units;
pub(crate) use dialogs::fitted_dialog_units;
pub(crate) use dialogs::message_box_w;
pub(crate) use dialogs::poll_message_box;
pub(crate) use dialogs::read_dialog_template;
pub(crate) use dialogs::start_message_box;
use dialogs::*;

mod exports;
pub use exports::register;

mod file_copy;
mod file_io;
pub(crate) use file_io::read_guest_file_for;
use file_io::*;

mod gdi_blit;
mod gdi_dib_transfer;
pub(crate) use gdi_blit::snapshot_bitmap_pixels;
pub(crate) use gdi_blit::stretch_blt_inner;
pub(crate) use gdi_blit::sync_bitmap_to_guest;
pub(crate) use gdi_blit::sync_dib_from_guest;
use gdi_blit::*;

mod gdi_objects;
pub(crate) use gdi_objects::delete_gdi_object;
pub(crate) use gdi_objects::delete_object;
pub(crate) use gdi_objects::reclaim_deleted_bitmaps;
pub(crate) use gdi_objects::register_gdi_font;
pub(crate) use gdi_objects::register_gdi_pen;
use gdi_objects::*;

mod gdi_text;
use gdi_text::*;

mod guest_strings;
pub(crate) use guest_strings::read_crt_cstr;
pub(crate) use guest_strings::read_guest_wstr_lossy;
pub(crate) use guest_strings::read_wstr;
pub(crate) use guest_strings::wide_to_bytes;
use guest_strings::*;

mod input_dispatch;
pub(crate) use input_dispatch::monotonic_ms;
pub(crate) use input_dispatch::remap_input;
pub(crate) use input_dispatch::set_cursor;
pub(crate) use input_dispatch::set_focus_value;
use input_dispatch::*;

mod menu_dispatch;
use menu_dispatch::*;

mod message_dispatch;
pub(crate) use message_dispatch::enqueue_window_message;
pub(crate) use message_dispatch::notification_recipients;
pub(crate) use message_dispatch::registered_window_message_id;
pub(crate) use message_dispatch::send_back_to_focus_window;
pub(crate) use message_dispatch::send_message_w;
use message_dispatch::*;

mod module_loader;
pub(crate) use module_loader::attach_static_imports;
pub(crate) use module_loader::free_library;
pub(crate) use module_loader::gles_module_handle;
pub(crate) use module_loader::native_dsa_import;
pub(crate) use module_loader::native_import;
pub(crate) use module_loader::native_import_available;
pub(crate) use module_loader::native_import_preferred;
pub(crate) use module_loader::runtime_hle_dll;
use module_loader::*;

mod multimedia_timers;
use multimedia_timers::*;

mod process_handles;
pub(crate) use process_handles::close_handle;
pub(crate) use process_handles::close_handle_value;
pub(crate) use process_handles::event_key;
pub(crate) use process_handles::set_thread_error;
use process_handles::*;

mod resource_api;
pub use resource_api::decode_resource_string;
pub(crate) use resource_api::lookup_resource;
pub(crate) use resource_api::lookup_resource_in_module;
pub(crate) use resource_api::read_wide_resource_key;
pub(crate) use resource_api::resource_string;
pub(crate) use resource_api::resource_string_in_module;
pub(crate) use resource_api::resource_string_span;
use resource_api::*;
pub(crate) use resource_api::{load_bitmap_w, register_rgb_bitmap};

mod synchronization;
use synchronization::*;

mod system_info;
pub(crate) use system_info::one_returning;
pub(crate) use system_info::zero_returning;
use system_info::*;

mod thread_scheduler;
pub(crate) use thread_scheduler::current_thread_id;
pub(crate) use thread_scheduler::park_worker_for_retry;
pub(crate) use thread_scheduler::resume_worker_reenter;
pub(crate) use thread_scheduler::schedule_cpu_quantum;
pub(crate) use thread_scheduler::schedule_idle;
pub(crate) use thread_scheduler::sleep;
pub(crate) use thread_scheduler::wait_display_until;
pub(crate) use thread_scheduler::wake_due_worker;
use thread_scheduler::*;

mod virtual_memory;
pub(crate) use virtual_memory::do_alloc;
pub(crate) use virtual_memory::do_alloc_cpp;
pub(crate) use virtual_memory::do_free;
pub(crate) use virtual_memory::do_realloc;
pub(crate) use virtual_memory::operator_delete;
pub(crate) use virtual_memory::operator_new;
mod heaps;
pub(crate) use heaps::FAKE_PROCESS_HEAP;
use heaps::*;
use virtual_memory::*;

mod window_lifecycle;
pub use window_lifecycle::activate_taskbar_window;
pub(crate) use window_lifecycle::apply_destroy_unwind;
pub(crate) use window_lifecycle::focus_belongs_to_window;
pub use window_lifecycle::post_desktop_character;
pub(crate) use window_lifecycle::prepare_destroy_unwind;
pub(crate) use window_lifecycle::queue_window_size;
pub(crate) use window_lifecycle::register_class_w;
pub(crate) use window_lifecycle::register_window_class;
pub(crate) use window_lifecycle::related_window;
pub(crate) use window_lifecycle::release_window_create_scratch;
pub(crate) use window_lifecycle::window_class_info;
pub(crate) use window_lifecycle::window_exists;
pub(crate) use window_lifecycle::window_is_visible;
pub(crate) use window_lifecycle::FAKE_DESKTOP_HWND;
use window_lifecycle::*;

mod window_paint;
pub(crate) use window_paint::queue_window_paint;
pub(crate) use window_paint::resize_window_dc;
use window_paint::*;

/// Map a runtime image at a fresh module-region slot and record
/// its resources and, for native DLLs, exports and imports. Returns `None` when the file can't be found
/// or parsed, or when the module region is exhausted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleLoadMode {
    Executable,
    Resident,
    DataFile,
}

struct NativeModuleGraph {
    new: Vec<u32>,
    order: Vec<u32>,
    mode: ModuleLoadMode,
    forwarders: std::collections::HashMap<(u32, String), pocket_pe::ExportForwarder>,
    paths: std::collections::HashMap<u32, std::path::PathBuf>,
}

#[path = "coredll/image_loader.rs"]
mod image_loader;
use image_loader::{load_library_datafile, resolve_graph_export};

#[cfg(test)]
mod colors_time_tests;

/// Status-bar control messages we honour. `WM_USER` is 0x400.
mod sb;

mod ne2000_probe;

/// Borrow either the framebuffer or a memory bitmap as a writable
/// surface, given a DC handle.
mod clipping;

struct DecodedDib {
    bytes: Vec<u8>,
    dims: (u32, u32),
}

pub(crate) struct DestroyUnwind {
    thread: usize,
    sp: u32,
    completed: Vec<u32>,
}

use pocket_kernel::audio::decode_pcm_wave;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pocket_menu_tests;

#[cfg(test)]
mod pointer_capture_tests;

#[cfg(test)]
mod broadcast_delivery_tests;

#[cfg(test)]
mod startup_command_line_tests;

#[cfg(test)]
mod wave_open_capacity_tests;

#[cfg(test)]
mod pocket_shell_geometry_tests;

#[cfg(test)]
mod async_press_history_tests;

#[cfg(test)]
mod display_device_enumeration_tests;

#[cfg(test)]
mod imm_context_tests;

#[cfg(test)]
mod retained_window_dc_tests;

#[cfg(test)]
mod power_requirement_api_tests;

#[cfg(test)]
mod variadic_abi_tests;

#[cfg(test)]
mod unsigned_division_helper_tests;

#[cfg(test)]
mod signed_long_long_helper_tests;

#[cfg(test)]
mod fixed_wide_case_tests;

#[cfg(test)]
mod nonclient_icon_tests;

#[cfg(test)]
mod focus_return_tests;

#[cfg(test)]
mod combo_edit_tests;

#[cfg(test)]
#[path = "coredll/thread_callbacks_tests.rs"]
mod thread_callbacks_tests;

#[cfg(test)]
mod shell_file_tests;
