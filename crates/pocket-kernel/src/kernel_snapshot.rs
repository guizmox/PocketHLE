//! Process-owned WinCE checkpoint data; shared domains are coordinated separately.

use super::*;
use serde::{Deserialize, Serialize};

#[path = "kernel_snapshot_install.rs"]
mod install;
#[path = "kernel_snapshot_validation.rs"]
mod validation;

#[derive(Serialize, Deserialize)]
struct ProcessFamily {
    children: HashMap<u32, ChildProcess>,
    pending: Option<ProcessLaunch>,
    suspended: Option<ProcessLaunch>,
    scheduled: HashMap<String, (std::time::SystemTime, String)>,
    results: HashMap<(usize, u32, u32), Result<u32, u32>>,
}

fn validate_dialog_units(
    units: &std::collections::BTreeMap<u32, [i32; 2]>,
    owner: impl Fn(u32) -> bool,
) -> Result<(), String> {
    if units.len() > 4096
        || units.iter().any(|(hwnd, units)| {
            !owner(*hwnd) || units.iter().any(|unit| !(1..=4096).contains(unit))
        })
    {
        return Err("Invalid saved dialog units".into());
    }
    Ok(())
}

fn validate_gprs_ras_entry(entry: Option<&str>) -> Result<(), String> {
    if entry.is_some_and(|entry| {
        entry.is_empty() || entry.encode_utf16().count() > 20 || entry.chars().any(char::is_control)
    }) {
        return Err("invalid checkpoint GPRS phone-book entry".into());
    }
    Ok(())
}

fn resource_source_exists(
    image_base: u32,
    image_size: u32,
    modules: &[LoadedModule],
    source: u32,
) -> bool {
    let contains = |(base, size): (u32, u32)| {
        source >= base && u64::from(source) + 2 <= u64::from(base) + u64::from(size)
    };
    contains((image_base, image_size))
        || modules
            .iter()
            .any(|m| m.resident_regions.iter().copied().any(contains))
}

fn validate_ce_profile(version: Option<(u32, u32, u32)>, signature_bits: u8) -> Result<(), String> {
    if let Some(version) = version {
        if crate::ce_services::ApiSetAbi::for_image_version(version)
            .map(crate::ce_services::ApiSetAbi::signature_bits)
            != Some(signature_bits)
        {
            return Err("Windows CE profile and API-set ABI do not match".into());
        }
    }
    Ok(())
}

// Stable IDs: high byte is the domain, low byte the field. Never renumber or
// reuse an ID; bump only the affected record version when its payload changes.
pocket_snapshot::snapshot_fields! {
pub struct KernelSnapshot {
    // Memory.
    0x0101, 2 => heap: HeapSnapshot, decode = heap_snapshot::read_snapshot_record;
    0x0102, 1 => memory_profile: Option<(u32, u32)>;
    // Files and handles.
    0x0201, 8 => vfs: vfs::VfsFileSnapshot, decode = vfs::read_snapshot_record;
    0x0202, 1 => mappings: Option<file_mapping::MappingSnapshot>;
    0x0203, 1 => handles: handles::HandleSnapshot;
    0x0204, 2 => find_handles: HashMap<u32, std::collections::VecDeque<vfs::FindEntry>>;
    0x0205, 1 => next_find_handle: u32;
    0x0206, 1 => temporary_files: vfs::TemporaryFiles = vfs::TemporaryFiles::default();
    0x0207, 1 => file_metadata: vfs::MetadataSnapshot = vfs::MetadataSnapshot::default();
    0x0208, 1 => console_devices: vfs::ConsoleSnapshot = vfs::ConsoleSnapshot::default();
    0x0209, 1 => view_protections: std::collections::BTreeMap<u32,u32> = std::collections::BTreeMap::new();
    0x020a, 1 => crt_stream_eof: std::collections::HashSet<u32> = std::collections::HashSet::new();
    // Process services.
    0x0301, 1 => registry: registry::RegistryProcessSnapshot;
    0x0302, 1 => crypto: crypto::CryptoState;
    0x0303, 1 => msxml: msxml::MsxmlState;
    0x0304, 1 => sdl: sdl::SdlState;
    0x0305, 1 => cedb: cedb::ContactSnapshot;
    0x0306, 2 => internet: internet::InternetSnapshot, decode = internet::read_snapshot_record;
    0x0317, 2 => internet_notifications: HashMap<u32, internet::Notification>, decode = internet::read_notifications_record = HashMap::new();
    0x0322, 1 => gprs_ras_entry: Option<String> = None;
    0x0323, 1 => internet_response_files: internet::ResponseFiles = Default::default();
    0x0307, 1 => zlib: zlib::ZlibStreams;
    0x0308, 1 => native_com: crate::com::NativeState = crate::com::NativeState::default();
    0x0309, 1 => com_streams: crate::com::Streams = crate::com::Streams::default();
    0x030b, 2 => typed_cedb: cedb::generic::Snapshot = cedb::generic::Snapshot::default();
    0x030a, 1 => com_bindings: crate::com::Bindings = crate::com::Bindings::default();
    0x030c, 1 => automation: crate::automation::Snapshot = crate::automation::Snapshot::default();
    0x0318, 2 => automation_arrays: HashMap<u32, crate::automation::ArrayVector>, decode = crate::automation::read_array_record = HashMap::new();
    0x030d, 1 => console: crate::console::State = crate::console::State::default();
    0x030f, 1 => ce_services: crate::ce_services::Snapshot = crate::ce_services::Snapshot::default();
    0x0321, 2 => ce_legacy_notifications: crate::ce_services::LegacyNotifications = Default::default();
    0x0314, 1 => system_sounds: system_sound::SoundState = system_sound::SoundState::default();
    0x0316, 1 => com_errors: crate::com_error::State = crate::com_error::State::default();
    0x0315, 1 => property_sheets: crate::property_sheets::State = crate::property_sheets::State::default();
    0x0313, 1 => dialog_units: std::collections::BTreeMap<u32, [i32; 2]> = std::collections::BTreeMap::new();
    0x0312, 1 => shell_registration: crate::windowing::ShellRegistration = crate::windowing::ShellRegistration::default();
    0x031b, 1 => taskbar_notifications: crate::taskbar::TaskbarState = Default::default();
    0x031c, 2 => cedb_notifications: cedb::notifications::ProcessNotifications, decode = cedb::notifications::read_snapshot_record = Default::default();
    0x0311, 1 => ce_version: Option<(u32, u32, u32)> = None;
    0x0324, 1 => ce_exception_handler: u32 = 0;
    0x0319, 1 => ce_exception_filter: u32 = 0;
    0x031a, 1 => ce_function_tables: std::collections::BTreeMap<u32, (u32, u32)> = Default::default();
    0x0310, 1 => ce_runtime: crate::ce_runtime::State = crate::ce_runtime::State::default();
    0x030e, 1 => device_settings: crate::device_settings::Settings = crate::device_settings::Settings::default();
    // Media.
    0x0401, 1 => audio: audio::AudioSnapshot;
    0x0402, 1 => gz_files: crate::gz::GzFiles;
    // Graphics.
    0x0513, 1 => resource_strings: HashMap<u32,u32> = HashMap::new();
    0x0512, 1 => menu_drawing: gdi::MenuDrawingSnapshot = gdi::MenuDrawingSnapshot::default();
    0x0511, 1 => image_state: gdi::ImageState = gdi::ImageState::default();
    0x0510, 1 => font_sources: gdi::FontSources = gdi::FontSources::default();
    0x0501, 2 => gdi: gdi::GdiSnapshot, decode = gdi::read_snapshot_record;
    0x0502, 1 => display: framebuffer::DisplaySnapshot;
    0x0503, 1 => fb_mapped: bool;
    0x0504, 1 => guest_fb_pitch: u32;
    0x0505, 1 => direct_fb_frames: u64;
    0x0506, 1 => gapi_column_major: bool;
    0x0507, 1 => gx_last_pushed_counter: u64;
    0x0514, 1 => gx_suspended: bool = false;
    0x0515, 1 => gx_input_open: bool = false;
    0x0516, 1 => all_keys: bool = false;
    0x0517, 1 => hardware_keyboard_disabled: bool = false;
    0x0518, 1 => main_panel_lock: bool = false;
    0x0508, 1 => gx_draw_active: bool;
    0x0509, 1 => gx_draw_thread: usize;
    0x050a, 1 => gx_explicit_present: bool;
    0x050b, 1 => gx_guest_signature: Option<u64>;
    0x050c, 1 => gles_strings: std::collections::HashMap<String, u32>;
    0x050d, 1 => gapi_keys_queried: bool;
    0x050e, 1 => gapi_action_key: u16;
    0x050f, 1 => shell_toolbars: HashMap<u32, shell_menu::Toolbar> = HashMap::new();
    0x0519, 1 => pending_foreground_parent: Option<u32> = None;
    // Scheduler and continuations.
    0x0601, 1 => schedule: ScheduleSnapshot;
    0x0602, 1 => timed_send: crate::timed_send::State = crate::timed_send::State::default();
    0x0603, 1 => fibers: crate::fibers::State = crate::fibers::State::default();
    0x0604, 1 => nonvolatile_vfp: HashMap<usize,[u64;8]> = HashMap::new();
    // Process and modules.
    0x0701, 1 => module_path: String;
    0x0702, 1 => process_launch_enabled: bool;
    0x0703, 1 => family: ProcessFamily;
    0x0704, 1 => command_line_cache: Option<u32>;
    0x0705, 1 => command_line: Option<String>;
    0x0706, 1 => next_process_id: u32;
    0x0707, 1 => random_seed: u32;
    0x0708, 1 => resources: Vec<ResourceEntry>;
    0x0709, 1 => image_base: u32;
    0x070a, 1 => image_size: u32;
    0x070b, 1 => image_entry: u32;
    0x070c, 1 => dynamic_exports: HashMap<u32, HashMap<String, u32>>;
    0x070d, 1 => image_imports: Vec<pocket_pe::ImportSymbol>;
    0x070e, 1 => gles_local_ordinals: HashMap<String, HashMap<u16, String>>;
    0x070f, 1 => runtime_thunks: HashMap<u32, Thunk>;
    0x0710, 1 => module_attach_frames: Vec<ModuleAttachFrame>;
    0x0711, 1 => static_module_roots: Vec<u32>;
    0x0712, 1 => dll_notification_frame: Option<dll_lifecycle::DllNotificationFrame>;
    0x0713, 1 => next_module_handle: u32;
    0x0714, 1 => modules: Vec<LoadedModule>;
    0x0715, 1 => next_module_base: u32;
    0x0716, 1 => free_module_bases: Vec<u32>;
    0x0717, 1 => disabled_dll_thread_notifications: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    0x0718, 2 => image_metadata: crate::image_metadata::State = crate::image_metadata::State::default();
    // Windows and shell.
    0x0801, 1 => wnd_proc: u32;
    0x0802, 1 => window_class_procs: HashMap<String, u32>;
    0x0803, 1 => window_background: Option<u32>;
    0x0804, 1 => window_background_erase_pending: bool;
    0x0805, 1 => pending_create: Option<(u32, u32)>;
    0x0806, 1 => pending_startup: std::collections::VecDeque<(u32, u32, u32)>;
    0x0807, 1 => window_procs: HashMap<u32, u32>;
    0x0808, 1 => window_userdata: HashMap<u32, u32>;
    0x0809, 1 => window_classes: HashMap<u32, String>;
    0x080a, 1 => window_titles: HashMap<u32, String>;
    0x080b, 1 => window_class_controls: HashMap<String, controls::ControlClass>;
    0x080c, 1 => control_class_prototypes: HashMap<(usize, u32), controls::ControlClass>;
    0x080d, 1 => window_styles: HashMap<u32, (u32, u32)>;
    0x080e, 1 => window_parents: HashMap<u32, u32>;
    0x080f, 1 => window_threads: HashMap<u32, usize>;
    0x0810, 1 => window_input_contexts: HashMap<u32, u32>;
    0x084b, 1 => input_contexts: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    0x0852, 1 => keyboard_hook: Option<crate::keyboard_hook::Registration> = None;
    0x0851, 1 => hotkeys: Vec<crate::window_aux::HotKey> = Vec::new();
    0x0850, 1 => window_regions: crate::window_aux::WindowRegions = Default::default();
    0x084f, 1 => ime_compositions: std::collections::BTreeMap<u32, controls::ImeComposition> = Default::default();
    0x084a, 1 => paint_regions: HashMap<(usize, u32, u32), u32> = HashMap::new();
    0x0811, 1 => window_rects: HashMap<u32, (i32, i32, i32, i32)>;
    0x0812, 1 => window_dcs: HashMap<u32, u32>;
    0x0813, 1 => window_visibility: HashMap<u32, bool>;
    0x0814, 1 => window_user_data: u32;
    0x0815, 1 => synthetic_create_sent: bool;
    0x0816, 1 => synthetic_size_sent: bool;
    0x0817, 1 => create_frame: Option<WindowCallbackFrame>;
    0x0818, 1 => create_frame_hwnd: u32;
    0x0819, 1 => create_frame_stack: Vec<(WindowCallbackFrame, CreateStage, u32)>;
    0x081a, 1 => create_stage: CreateStage;
    0x081b, 1 => dialog_frame: Option<GuestCallFrame>;
    0x081c, 1 => dialog_frame_hwnd: u32;
    0x081d, 1 => active_window: u32;
    0x081e, 1 => window_ids: HashMap<u32, u32>;
    0x081f, 1 => scroll_info: HashMap<(u32, u32), [i32; 5]>;
    0x0820, 1 => window_extra: HashMap<(u32, i32), u32>;
    0x0821, 1 => dialog_default_frames: Vec<(usize, u32, GuestCallFrame)>;
    0x0822, 1 => dialog_frame_stack: Vec<(GuestCallFrame, u32)>;
    0x0823, 1 => parked_dialog_callbacks: HashMap<usize, DialogCallbackState>;
    0x0824, 1 => window_destroy_frames: Vec<WindowDestroyFrame>;
    0x0825, 1 => control_notify_frames: Vec<ControlNotifyFrame>;
    0x0826, 1 => gesture_frames: Vec<(usize, u32, GuestCallFrame, u32)>;
    0x0827, 1 => dialog_key_frames: Vec<DialogKeyFrame>;
    0x0828, 1 => accelerator_frames: Vec<(usize, u32, GuestCallFrame)>;
    0x0829, 1 => shell_status: Option<u32>;
    0x082a, 1 => status_bar: Option<StatusBar>;
    0x082b, 1 => controls: controls::Controls;
    0x082c, 1 => modal: Option<msgbox::MessageBox>;
    0x0853, 1 => local_document: Option<local_document::Navigation> = None;
    0x0854, 1 => previous_window_adapters: HashMap<u32, u32> = Default::default();
    0x082d, 1 => shell_keyboard: shell_keyboard::ShellKeyboard;
    0x0845, 1 => sip_default_rect: Option<[i32;4]> = None;
    0x082e, 1 => message_box_spins: u32;
    0x082f, 1 => modal_dialog: Option<ModalDialog>;
    0x0830, 1 => notification_icons: HashMap<(u32, u32), desktop_services::NotificationIcon>;
    0x0831, 1 => menus: HashMap<u32, HashMap<u32, u32>>;
    0x0832, 1 => menu_items: HashMap<u32, Vec<MenuItem>>;
    0x0833, 1 => window_menus: HashMap<u32, u32>;
    0x0834, 1 => next_menu_handle: u32;
    0x0835, 1 => sub_menus: HashMap<(u32, u32), u32>;
    0x0836, 4 => edit_controls: HashMap<u32, controls::edit::EditState> = HashMap::new();
    0x0837, 1 => indeterminate_checks: std::collections::HashSet<u32> = std::collections::HashSet::new();
    0x0838, 1 => window_create_scratch: HashMap<(usize, u32, u32), u32> = HashMap::new();
    0x0839, 2 => clipboard: crate::clipboard::Snapshot = crate::clipboard::Snapshot::default();
    0x083a, 1 => document_lists: HashMap<u32, controls::doc_list::DocList> = HashMap::new();
    0x083b, 1 => window_aux: crate::window_aux::WindowAux = crate::window_aux::WindowAux::default();
    0x083c, 1 => updown: std::collections::BTreeMap<u32, controls::updown::UpDownState> = std::collections::BTreeMap::new();
    0x083d, 1 => updown_frames: Vec<controls::updown::UpDownFrame> = Vec::new();
    0x083e, 1 => common_controls: controls::common::Snapshot = controls::common::Snapshot::default();
    0x083f, 1 => common_frames: Vec<controls::common::NotifyFrame> = Vec::new();
    0x0840, 1 => carets: crate::caret::Carets = crate::caret::Carets::default();
    0x0841, 1 => classic_windows: crate::windowing::ClassicWindows = crate::windowing::ClassicWindows::default();
    0x0842, 1 => native_bars: controls::bars::Snapshot = controls::bars::Snapshot::default();
    0x0848, 2 => modal_interaction: Option<msgbox::Interaction> = None;
    0x0847, 1 => list_callbacks: controls::list_callbacks::Snapshot = controls::list_callbacks::Snapshot::default();
    0x0846, 1 => list_states: HashMap<u32, Vec<u32>> = HashMap::new();
    0x0844, 1 => control_panel: Option<crate::device_settings::ControlPanel> = None;
    0x0843, 1 => shell_layouts: crate::shell_menu::Layouts = crate::shell_menu::Layouts::default();
    0x084e, 1 => toolbar_labels: controls::bars::ToolbarLabels = Default::default();
    0x084d, 1 => command_bar_adornments: crate::shell_menu::CommandBarAdornments = crate::shell_menu::CommandBarAdornments::default();
    0x084c, 1 => list_selections: HashMap<u32, controls::ListSelection> = HashMap::new();
    0x0849, 1 => bar_extensions: controls::bars::Extensions = controls::bars::Extensions::default();
    // Devices and notifications.
    0x0901, 1 => serial: serial::SerialSnapshot;
    0x0902, 2 => pocketpc_processor: Option<Box<processor_info::Identity>>;
    0x0903, 1 => legacy_winsock: desktop_services::LegacyWinsock;
    0x0904, 1 => winsock_last_errors: HashMap<usize, u32>;
    0x0905, 1 => msg_queues: HashMap<u32, MsgQueue>, decode = message_queue::read_queues;
    0x0906, 1 => next_msg_queue_handle: u32;
    0x090d, 1 => msg_queue_links: message_queue::QueueLinks = message_queue::QueueLinks::legacy();
    0x0907, 1 => registry_notifications: registry::QueueNotifications;
    0x0908, 1 => power_notifications: power::Notifications;
    0x0909, 1 => device_notification_queues: HashMap<u32, u32>;
    0x090a, 1 => next_device_notification: u32;
    0x090b, 1 => battery_alerts: power::GizmondoAlerts;
    0x090c, 1 => ipv4: ipv4::Snapshot = Default::default();
}
}

/// These three tables describe the same live list controls and must be
/// validated against the same heap, paint frames and selection state.
struct ListCheckpoint {
    callbacks: controls::list_callbacks::Snapshot,
    selections: HashMap<u32, controls::ListSelection>,
    states: HashMap<u32, Vec<u32>>,
}

impl KernelState {
    /// Capture one process; device captures coordinate shared resources before
    /// invoking the same process-owned serializer.
    pub fn capture_snapshot(&mut self) -> Result<KernelSnapshot, String> {
        self.capture_snapshot_inner(false, Instant::now())
    }

    pub fn capture_device_process(&mut self, at: Instant) -> Result<KernelSnapshot, String> {
        self.capture_snapshot_inner(true, at)
    }

    pub fn capture_checkpoint_at(&mut self, at: Instant) -> Result<KernelSnapshot, String> {
        self.capture_snapshot_inner(false, at)
    }
    // Drain broadcasts before examining live resources. Their messages belong
    // to the schedule even when a later validation rejects the checkpoint.
    fn prepare_checkpoint(&mut self, coordinated: bool) -> Result<(), String> {
        // The schedule owns pending window messages in the archive.
        if !self
            .object_handles
            .pump_broadcasts(&mut self.posted_messages)
        {
            return Err("Window message queue full during checkpoint".into());
        }
        if self.local_streams.is_some() {
            return Err("Disconnect the internal device link before saving a snapshot.".into());
        }
        if self.object_handles.device_shutdown_requested() {
            return Err("The Windows CE device is shutting down.".into());
        }
        validate_ce_profile(
            self.ce_version,
            self.object_handles
                .services
                .api_set_signature_bits()
                .map_err(|error| format!("Cannot query CE ABI: {error}"))?,
        )?;
        for (active, resource) in [
            (self.outbound_sms.is_some(), "outbound SMS"),
            (
                self.window_aux.keyboard_callback.is_some(),
                "keyboard hook callback",
            ),
            (
                self.ce_version.is_some() && crate::ce_runtime::native_api_sets_requested(),
                "experimental native CE networking",
            ),
            (
                self.process_exit_code.is_some() || self.should_stop,
                "process shutdown",
            ),
            (
                !coordinated
                    && (self.launches.pending.is_some()
                        || self.launches.suspended.is_some()
                        || !self.child_processes.is_empty()
                        || !self.launches.replies.is_empty()),
                "child process",
            ),
            (
                !coordinated
                    && self.launches.scheduled.values().any(|(_, target)| {
                        matches!(ce_services::Context::named_event(target), None | Some(""))
                    }),
                "scheduled executable launch",
            ),
        ] {
            if active {
                return Err(format!(
                    "checkpoint contains unsupported live WinCE resources ({resource})"
                ));
            }
        }
        self.ce_runtime.validate(
            |t| t <= self.threads.len(),
            |m| {
                m == self.image_base
                    || self.modules.iter().any(|x| x.base == m)
                    || self.dynamic_exports.contains_key(&m)
            },
        )?;
        self.crypto.validate_snapshot()?;
        self.msxml.validate_snapshot()?;
        self.sdl.validate_snapshot()?;
        Ok(())
    }

    fn validate_shell_checkpoint(&self) -> Result<(), String> {
        self.shell_registration.validate(&self.window_classes)?;
        self.shell_registration
            .taskbar_notifications
            .validate(&self.window_classes, self.shell_registration.taskbar)?;
        if self.controls.window_handles().any(|h| {
            self.controls
                .get(h)
                .is_some_and(|c| !c.toolbar.valid_help())
        }) {
            return Err("invalid checkpoint toolbar help text".into());
        }
        validate_dialog_units(&self.window_aux.dialog_units, |hwnd| {
            self.window_rects.contains_key(&hwnd) || self.controls.panel(hwnd).is_some()
        })?;
        self.system_sounds.validate(|thread| {
            thread == 0 || self.threads.get(thread - 1).is_some_and(|t| !t.finished)
        })?;
        Ok(())
    }
    fn capture_list_checkpoint(&self) -> Result<ListCheckpoint, String> {
        let list_callbacks = controls::list_callbacks::Snapshot::capture(
            &self.controls,
            &self.gdi.list_paint_frames,
        );
        list_callbacks.validate(&self.controls, &self.gdi, |p, n| {
            self.heap.msize(p).is_some_and(|s| s >= n)
        })?;
        let list_selections = self.controls.snapshot_list_selections();
        self.controls.validate_list_selections(&list_selections)?;
        let list_states = self.controls.snapshot_list_states();
        self.controls.validate_list_states(&list_states)?;
        Ok(ListCheckpoint {
            callbacks: list_callbacks,
            selections: list_selections,
            states: list_states,
        })
    }
    fn capture_snapshot_inner(
        &mut self,
        coordinated: bool,
        at: Instant,
    ) -> Result<KernelSnapshot, String> {
        self.prepare_checkpoint(coordinated)?;
        let memory_profile = self.memory_division.as_ref().map(|ram| {
            let ram = ram.snapshot();
            (ram.total_pages, ram.store_pages)
        });
        self.validate_shell_checkpoint()?;
        let ListCheckpoint {
            callbacks: list_callbacks,
            selections: list_selections,
            states: list_states,
        } = self.capture_list_checkpoint()?;
        gdi::validate_resource_strings(
            &self.gdi.resource_strings,
            |p| self.heap.msize(p),
            |source| {
                resource_source_exists(self.image_base, self.image_size, &self.modules, source)
            },
        )?;
        let (gdi, font_sources, image_state, menu_drawing) = self.gdi.capture_checkpoint()?;
        image_state.validate_window(|hwnd| {
            self.window_rects.contains_key(&hwnd)
                || self.controls.get(hwnd).is_some()
                || self.controls.panel(hwnd).is_some()
        })?;
        menu_drawing.validate(
            &self.gdi,
            &self.menu_items,
            |p, n| self.heap.msize(p).is_some_and(|size| size >= n),
            |thread, hwnd| {
                (self.window_classes.contains_key(&hwnd)
                    || self.controls.get(hwnd).is_some()
                    || self.controls.panel(hwnd).is_some())
                    && if thread == 0 {
                        self.main_thread.exit_code.is_none()
                    } else {
                        self.threads.get(thread - 1).is_some_and(|t| !t.finished)
                    }
            },
            &self.dynamic_exports,
        )?;
        let mut private_files = HashMap::new();
        let mappings = self.mapped_views.capture_snapshot(
            &self.vfs,
            &self.object_handles,
            &mut private_files,
            coordinated,
        )?;
        if coordinated {
            for object in self.object_handles.checkpoint_owned_backings() {
                self.vfs
                    .snapshot_object_handle(&object, &mut private_files)?;
            }
        }
        let mapping_files = mappings
            .as_ref()
            .map(|mapping| mapping.file_handles())
            .unwrap_or_default();
        let handles = self
            .object_handles
            .capture_process_handles_with_mappings(mappings.is_some(), coordinated)?;
        let schedule = self.capture_schedule();
        let internet = self.internet.capture_checkpoint()?;
        internet.validate_notifications(&self.internet.notifications)?;
        validate_gprs_ras_entry(self.internet.gprs_ras_entry.as_deref())?;
        let ce_services = self.object_handles.services.capture()?;
        let msg_queues = self.msg_queues.clone();
        Ok(KernelSnapshot {
            heap: self.heap.capture_snapshot(),
            vfs: self.vfs.capture_file_snapshot_with_mappings(
                &mapping_files,
                &private_files,
                coordinated,
                at,
            )?,
            temporary_files: self.vfs.capture_temporary_files()?,
            file_metadata: self.vfs.capture_metadata(&private_files)?,
            console_devices: self.vfs.capture_console(&private_files)?,
            console: self.console.clone(),
            ce_legacy_notifications: ce_services.legacy_notifications.clone(),
            ce_services,
            ce_runtime: self.ce_runtime.clone(),
            ce_exception_handler: self.ce_runtime.exception_handler,
            ce_exception_filter: self.ce_runtime.exception_filter,
            ce_function_tables: self.image_metadata.ce_function_tables.clone(),
            ce_version: self.ce_version,
            dialog_units: self.window_aux.dialog_units.clone(),
            shell_registration: self.shell_registration.snapshot(),
            taskbar_notifications: self.shell_registration.taskbar_notifications.clone(),
            control_panel: self.control_panel.clone(),
            device_settings: self.device_settings.clone(),
            view_protections: self.mapped_views.protections.clone(),
            crt_stream_eof: self.stream_flags.eof.clone(),
            mappings,
            handles,
            registry: self.registry.capture_process_snapshot()?,
            cedb: self.cedb.capture_checkpoint()?,
            typed_cedb: self.cedb.generic.capture_checkpoint(&mut self.vfs)?,
            cedb_notifications: self.object_handles.capture_cedb_notifications()?,
            internet,
            internet_notifications: self.internet.notifications.clone(),
            internet_response_files: self.internet.capture_response_files(),
            gprs_ras_entry: self.internet.gprs_ras_entry.clone(),
            timed_send: self.timed_send.clone(),
            fibers: self.fibers.clone(),
            nonvolatile_vfp: self.guest_nonvolatile_vfp.clone(),
            native_com: self.com.native.clone(),
            com_errors: self.com.errors.clone(),
            com_streams: self.com.streams.clone(),
            com_bindings: self.com.bindings.clone(),
            automation: self.com.automation.capture(&self.heap.capture_snapshot())?,
            automation_arrays: self.com.automation.arrays.clone(),
            crypto: self.crypto.clone(),
            msxml: self.msxml.clone(),
            sdl: self.sdl.clone(),
            serial: serial::SerialSnapshot::capture(&self.serial_ports, at)?,
            audio: self.audio.capture_snapshot_at(at)?,
            gdi,
            font_sources,
            image_state,
            menu_drawing,
            resource_strings: self.gdi.resource_strings.clone(),
            shell_toolbars: self.gdi.shell_toolbars.clone(),
            display: self.framebuffer.capture_snapshot()?,
            schedule,
            zlib: self.zlib_streams.capture_snapshot(),
            memory_profile,
            module_path: self.module_path.clone(),
            process_launch_enabled: self.launches.enabled,
            family: ProcessFamily {
                children: self.child_processes.clone(),
                pending: self.launches.pending.clone(),
                suspended: self.launches.suspended.clone(),
                scheduled: self.launches.scheduled.clone(),
                results: self.launches.replies.clone(),
            },
            command_line_cache: self.command_line_cache,
            command_line: self.command_line.clone(),
            next_process_id: self.next_process_id,
            random_seed: self.random_seed,
            resources: self.resources.clone(),
            image_base: self.image_base,
            image_size: self.image_size,
            image_entry: self.image_entry,
            dynamic_exports: self.dynamic_exports.clone(),
            image_imports: self.image_imports.clone(),
            gles_local_ordinals: self.gles_local_ordinals.clone(),
            runtime_thunks: self.runtime_thunks.clone(),
            module_attach_frames: self.module_attach_frames.clone(),
            static_module_roots: self.static_module_roots.clone(),
            disabled_dll_thread_notifications: self.disabled_dll_thread_notifications.clone(),
            dll_notification_frame: self.dll_notification_frame.clone(),
            next_module_handle: self.next_module_handle,
            modules: self.modules.clone(),
            next_module_base: self.module_slots.next,
            free_module_bases: self.module_slots.free.clone(),
            image_metadata: self.image_metadata.clone(),
            fb_mapped: self.fb_mapped,
            guest_fb_pitch: self.guest_fb_pitch,
            direct_fb_frames: self.display_sync.direct_frames,
            gapi_column_major: self.display_sync.column_major,
            gx_last_pushed_counter: self.display_sync.pushed_revision,
            gx_suspended: self.display_sync.suspended,
            gx_input_open: self.display_sync.input_open,
            all_keys: self.all_keys,
            hardware_keyboard_disabled: self.hardware_keyboard_disabled,
            gx_draw_active: self.display_sync.drawing,
            gx_draw_thread: self.display_sync.owner,
            pending_foreground_parent: self.display_sync.pending_foreground_parent,
            gx_explicit_present: self.display_sync.explicit_present,
            gx_guest_signature: self.display_sync.signature,
            gles_strings: self.gles_strings.clone(),
            wnd_proc: self.wnd_proc,
            window_class_procs: self.window_class_procs.clone(),
            window_background: self.window_background,
            window_background_erase_pending: self.window_background_erase_pending,
            pending_create: self.pending_create,
            pending_startup: self.pending_startup.clone(),
            find_handles: self.searches.remaining.clone(),
            next_find_handle: self.searches.next,
            main_panel_lock: self.framebuffer.directdraw.main_panel_lock,
            previous_window_adapters: self.previous_window_adapters.clone(),
            window_procs: self.window_procs.clone(),
            window_userdata: self.window_userdata.clone(),
            window_classes: self.window_classes.clone(),
            window_titles: self.window_titles.clone(),
            window_class_controls: self.window_class_controls.clone(),
            control_class_prototypes: self.control_class_prototypes.clone(),
            window_styles: self.window_styles.clone(),
            window_parents: self.window_parents.clone(),
            window_threads: self.window_threads.clone(),
            window_input_contexts: self.window_input_contexts.clone(),
            input_contexts: self.input_contexts.clone(),
            ime_compositions: self.controls.ime_compositions.clone(),
            paint_regions: self.paint_regions.clone(),
            window_rects: self.window_rects.clone(),
            window_dcs: self.window_dcs.clone(),
            window_visibility: self.window_visibility.clone(),
            window_user_data: self.window_user_data,
            synthetic_create_sent: self.synthetic_create_sent,
            synthetic_size_sent: self.synthetic_size_sent,
            create_frame: self.creation.frame,
            create_frame_hwnd: self.creation.hwnd,
            create_frame_stack: self.creation.stack.clone(),
            window_create_scratch: self.creation.scratch.clone(),
            create_stage: self.creation.stage,
            dialog_frame: self.dialog_callbacks.frame,
            dialog_frame_hwnd: self.dialog_callbacks.hwnd,
            active_window: self.active_window,
            window_ids: self.window_ids.clone(),
            scroll_info: self.scroll_info.clone(),
            window_extra: self.window_extra.clone(),
            dialog_default_frames: self.dialog_callbacks.defaults.clone(),
            dialog_frame_stack: self.dialog_callbacks.stack.clone(),
            parked_dialog_callbacks: self.parked_dialog_callbacks.clone(),
            window_destroy_frames: self.window_destroy_frames.clone(),
            control_notify_frames: self.control_notify_frames.clone(),
            gesture_frames: self.gesture_frames.clone(),
            dialog_key_frames: self.dialog_key_frames.clone(),
            accelerator_frames: self.accelerator_frames.clone(),
            shell_status: self.shell_status,
            status_bar: self.status_bar.clone(),
            controls: self.controls.snapshot_copy(),
            list_states,
            list_selections,
            list_callbacks,
            system_sounds: self.system_sounds.clone(),
            window_aux: self.window_aux.snapshot(),
            window_regions: self.window_aux.regions.clone(),
            hotkeys: self.window_aux.hotkeys.clone(),
            keyboard_hook: self.window_aux.keyboard_hook,
            property_sheets: self.property_sheets.clone(),
            carets: self.window_aux.carets.snapshot(),
            classic_windows: self.window_aux.classic.clone(),
            native_bars: self.controls.snapshot_bars(),
            toolbar_labels: controls::bars::ToolbarLabels::capture(&self.controls),
            bar_extensions: controls::bars::Extensions::capture(&self.controls, &self.gdi),
            shell_layouts: self.gdi.shell_menus.snapshot_layouts(),
            command_bar_adornments: self.gdi.shell_menus.command_bar_adornments.clone(),
            common_controls: self.controls.snapshot_common(),
            common_frames: self.controls.common_frames.clone(),
            updown: self.controls.snapshot_updown(),
            updown_frames: self.controls.updown_frames.clone(),
            clipboard: crate::clipboard::Snapshot {
                client: self.clipboard.clone(),
                shared: if coordinated {
                    None
                } else {
                    Some(self.object_handles.capture_clipboard()?)
                },
            },
            document_lists: self.controls.doc_lists.clone(),
            edit_controls: self.controls.snapshot_edits(),
            indeterminate_checks: self.controls.snapshot_checks(),
            modal: self.modal.clone(),
            modal_interaction: self.modal.as_ref().map(|m| m.interaction.clone()),
            local_document: self
                .local_document
                .as_ref()
                .map(|doc| doc.navigation.clone()),
            shell_keyboard: self.shell_keyboard.clone(),
            sip_default_rect: self.shell_keyboard.default_sip_rect,
            message_box_spins: self.message_box_spins,
            modal_dialog: self.modal_dialog.clone(),
            gapi_keys_queried: self.gapi_keys_queried,
            pocketpc_processor: self.pocketpc_processor.clone(),
            gapi_action_key: self.gapi_action_key,
            legacy_winsock: self.legacy_winsock.clone(),
            ipv4: self.ipv4.snapshot(),
            notification_icons: self.notification_icons.clone(),
            winsock_last_errors: self.winsock_last_errors.clone(),
            gz_files: self.gz_files.clone(),
            msg_queue_links: message_queue::QueueLinks::capture(&msg_queues),
            msg_queues,
            next_msg_queue_handle: self.next_msg_queue_handle,
            registry_notifications: self.registry_notifications.clone(),
            power_notifications: self.power_notifications.clone(),
            device_notification_queues: self.device_subscriptions.queues.clone(),
            next_device_notification: self.device_subscriptions.next,
            battery_alerts: self.battery_alerts.clone(),
            menus: self.menus.clone(),
            menu_items: self.menu_items.clone(),
            window_menus: self.window_menus.clone(),
            next_menu_handle: self.next_menu_handle,
            sub_menus: self.sub_menus.clone(),
        })
    }
}

impl KernelState {
    /// Queue releases for input already delivered to the emulated message pump.
    /// Fresh launches start with neutral polling and repeat state.
    pub fn snapshot_input_releases(&self) -> Vec<InputEvent> {
        let (x, y) = self.controls.cursor_position;
        let (x, y) = (
            x.clamp(0, i32::from(u16::MAX)) as u16,
            y.clamp(0, i32::from(u16::MAX)) as u16,
        );
        let mut releases: Vec<_> = self
            .held_keys
            .iter()
            .map(|&vk| InputEvent::KeyUp { vk })
            .collect();
        if self.pressed_keys[1] {
            releases.push(InputEvent::PointerUp { x, y });
        }
        for (key, message) in [(2, 0x205), (4, 0x208)] {
            if self.pressed_keys[key] {
                releases.push(InputEvent::MouseMessage {
                    message,
                    x,
                    y,
                    data: 0,
                });
            }
        }
        releases
    }

    pub fn restore_snapshot_input(&mut self, releases: Vec<InputEvent>) -> Result<(), String> {
        if releases.len() > 259
            || !releases.iter().all(|event| {
                matches!(
                    event,
                    InputEvent::KeyUp { .. }
                        | InputEvent::PointerUp { .. }
                        | InputEvent::MouseMessage {
                            message: 0x205 | 0x208,
                            ..
                        }
                )
            })
        {
            return Err("invalid snapshot input releases".into());
        }
        self.reset_foreground_input();
        self.pending_input.extend(releases);
        self.sdl.release_snapshot_inputs();
        Ok(())
    }
}

impl KernelSnapshot {
    /// Recreate only VFS-allocated temporary names, with rollback until the
    /// entire CPU/GPU/device reconstruction succeeds. Ordinary files retain
    /// the existing path/identity policy.
    pub fn prepare_temporary_files(
        &self,
        vfs: &mut vfs::Vfs,
    ) -> Result<vfs::SnapshotFileCommit, String> {
        vfs.prepare_temporary_files(&self.temporary_files)
    }
    pub fn prime_device_restore(
        &self,
        vfs: &vfs::Vfs,
        domain: &DeviceRestoreDomain,
    ) -> Result<(), String> {
        self.vfs.prime_device_restore(vfs, &domain.files)
    }
    pub fn take_device_audio(
        &mut self,
        keys: &std::collections::BTreeSet<u32>,
    ) -> std::collections::BTreeMap<u32, audio::MasSnapshot> {
        self.audio.take_device_mas(keys)
    }
    pub fn omit_device_wait_objects(&mut self) {
        self.schedule.omit_device_objects();
    }
    /// Check saved thunk bindings before replacing the running CPU.
    pub fn validate_driver_ordinals(&self, state: &KernelState) -> Result<(), String> {
        // Saved code may hold export addresses. Never restore thunks from a
        // different set of guest graphics libraries into the new process.
        for (dll, handle) in GUEST_3D_MODULES {
            if self.dynamic_exports.contains_key(&handle)
                != state.dynamic_exports.contains_key(&handle)
            {
                return Err(format!(
                    "Snapshot uses a different graphics profile ({dll}). Restart the game."
                ));
            }
        }
        for dll in ["ws2.dll", "btd.dll"] {
            if self.gles_local_ordinals.get(dll) != state.gles_local_ordinals.get(dll) {
                return Err(format!(
                    "Snapshot uses different {dll} ordinals. Restart the CE image."
                ));
            }
        }
        Ok(())
    }

    pub fn is_device_process(&self) -> bool {
        self.handles.is_device_process()
    }
    pub fn program_path(&self) -> &str {
        &self.module_path
    }
    pub fn process_id(&self) -> u32 {
        self.handles.process_id()
    }

    /// The receiving state is newly configured by normal launch, including
    /// mounts and the registry backing. Discard it if restoration fails.
    pub fn restore(
        self,
        state: &mut KernelState,
    ) -> Result<Option<file_mapping::MappingSnapshot>, String> {
        self.restore_with_domain(state, None)
    }

    pub fn restore_with_domain(
        mut self,
        state: &mut KernelState,
        domain: Option<&DeviceRestoreDomain>,
    ) -> Result<Option<file_mapping::MappingSnapshot>, String> {
        self.ce_services.legacy_notifications = std::mem::take(&mut self.ce_legacy_notifications);
        validate_ce_profile(self.ce_version, self.ce_services.api_set_signature_bits())?;

        let ipv4 = std::mem::take(&mut self.ipv4).into_state()?;
        self.validate_restore(state, domain)?;
        self.msg_queue_links.prepare(
            self.process_id(),
            &mut self.msg_queues,
            self.next_msg_queue_handle,
        )?;
        self.install(state, domain, ipv4)
    }
}

impl KernelSnapshot {
    pub fn suspended_child_handle(&self) -> Result<Option<u32>, String> {
        let Some(request) = &self.family.suspended else {
            return Ok(None);
        };
        let child = self
            .family
            .children
            .get(&request.process_handle)
            .ok_or("suspended caller has no child record")?;
        if request.concurrent
            || request.creation_flags != 0
            || child.exit_code.is_some()
            || child.thread_handle != request.thread_handle
            || self.family.pending.is_some()
        {
            return Err("invalid suspended caller continuation".into());
        }
        Ok(Some(request.process_handle))
    }
}
