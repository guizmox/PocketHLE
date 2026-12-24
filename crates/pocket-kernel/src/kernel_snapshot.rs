//! Process-owned WinCE checkpoint data; shared domains are coordinated separately.

use super::*;
use serde::{Deserialize, Serialize};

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
    0x0902, 1 => pocketpc_processor: Option<processor_info::PocketPcProcessor>;
    0x0903, 1 => legacy_winsock: desktop_services::LegacyWinsock;
    0x0904, 1 => winsock_last_errors: HashMap<usize, u32>;
    0x0905, 1 => msg_queues: HashMap<u32, MsgQueue>;
    0x0906, 1 => next_msg_queue_handle: u32;
    0x0907, 1 => registry_notifications: registry::QueueNotifications;
    0x0908, 1 => power_notifications: power::Notifications;
    0x0909, 1 => device_notification_queues: HashMap<u32, u32>;
    0x090a, 1 => next_device_notification: u32;
    0x090b, 1 => battery_alerts: power::GizmondoAlerts;
    0x090c, 1 => ipv4: ipv4::Snapshot = Default::default();
}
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
    fn capture_snapshot_inner(
        &mut self,
        coordinated: bool,
        at: Instant,
    ) -> Result<KernelSnapshot, String> {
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
                    && (self.pending_process_launch.is_some()
                        || self.suspended_process_launch.is_some()
                        || !self.child_processes.is_empty()
                        || !self.process_launch_results.is_empty()),
                "child process",
            ),
            (
                !coordinated
                    && self.scheduled_process_launches.values().any(|(_, target)| {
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
        let memory_profile = self.memory_division.as_ref().map(|ram| {
            let ram = ram.snapshot();
            (ram.total_pages, ram.store_pages)
        });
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
            crt_stream_eof: self.crt_stream_eof.clone(),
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
            process_launch_enabled: self.process_launch_enabled,
            family: ProcessFamily {
                children: self.child_processes.clone(),
                pending: self.pending_process_launch.clone(),
                suspended: self.suspended_process_launch.clone(),
                scheduled: self.scheduled_process_launches.clone(),
                results: self.process_launch_results.clone(),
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
            next_module_base: self.next_module_base,
            free_module_bases: self.free_module_bases.clone(),
            image_metadata: self.image_metadata.clone(),
            fb_mapped: self.fb_mapped,
            guest_fb_pitch: self.guest_fb_pitch,
            direct_fb_frames: self.direct_fb_frames,
            gapi_column_major: self.gapi_column_major,
            gx_last_pushed_counter: self.gx_last_pushed_counter,
            gx_suspended: self.gx_suspended,
            gx_input_open: self.gx_input_open,
            all_keys: self.all_keys,
            hardware_keyboard_disabled: self.hardware_keyboard_disabled,
            gx_draw_active: self.gx_draw_active,
            gx_draw_thread: self.gx_draw_thread,
            gx_explicit_present: self.gx_explicit_present,
            gx_guest_signature: self.gx_guest_signature,
            gles_strings: self.gles_strings.clone(),
            wnd_proc: self.wnd_proc,
            window_class_procs: self.window_class_procs.clone(),
            window_background: self.window_background,
            window_background_erase_pending: self.window_background_erase_pending,
            pending_create: self.pending_create,
            pending_startup: self.pending_startup.clone(),
            find_handles: self.find_handles.clone(),
            next_find_handle: self.next_find_handle,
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
            create_frame: self.create_frame.clone(),
            create_frame_hwnd: self.create_frame_hwnd,
            create_frame_stack: self.create_frame_stack.clone(),
            window_create_scratch: self.window_create_scratch.clone(),
            create_stage: self.create_stage,
            dialog_frame: self.dialog_frame,
            dialog_frame_hwnd: self.dialog_frame_hwnd,
            active_window: self.active_window,
            window_ids: self.window_ids.clone(),
            scroll_info: self.scroll_info.clone(),
            window_extra: self.window_extra.clone(),
            dialog_default_frames: self.dialog_default_frames.clone(),
            dialog_frame_stack: self.dialog_frame_stack.clone(),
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
            pocketpc_processor: self.pocketpc_processor,
            gapi_action_key: self.gapi_action_key,
            legacy_winsock: self.legacy_winsock.clone(),
            ipv4: self.ipv4.snapshot(),
            notification_icons: self.notification_icons.clone(),
            winsock_last_errors: self.winsock_last_errors.clone(),
            gz_files: self.gz_files.clone(),
            msg_queues: self.msg_queues.clone(),
            next_msg_queue_handle: self.next_msg_queue_handle,
            registry_notifications: self.registry_notifications.clone(),
            power_notifications: self.power_notifications.clone(),
            device_notification_queues: self.device_notification_queues.clone(),
            next_device_notification: self.next_device_notification,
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
        let ipv4 = self.ipv4.into_state()?;
        self.internet
            .validate_notifications(&self.internet_notifications)?;
        if self.input_contexts.len() > 4096
            || self.input_contexts.iter().any(|(&id, &t)| {
                !(0x494e0000..0x494f0000).contains(&id) || !self.schedule.contains_thread(t)
            })
        {
            return Err("invalid checkpoint input-context owner".into());
        }
        if self.ime_compositions.len() > controls::ImeComposition::MAX_CONTEXTS
            || self.ime_compositions.iter().any(|(&id, composition)| {
                let thread = self.input_contexts.get(&id).copied().or_else(|| {
                    id.checked_sub(0x494d_0001)
                        .filter(|_| id < 0x494e_0000)
                        .map(|thread| thread as usize)
                });
                !composition.valid()
                    || !self.controls.ime_open_contexts.contains(&id)
                    || !thread.is_some_and(|thread| self.schedule.contains_thread(thread))
            })
        {
            return Err("invalid checkpoint IME composition".into());
        }

        if self
            .internet_notifications
            .values()
            .any(|n| !self.schedule.contains_thread(n.thread))
        {
            return Err("saved WinINet callback has no owning thread".into());
        }

        if state.ce_version.is_some() && self.ce_version != state.ce_version {
            return Err("Snapshot belongs to another Windows CE profile".into());
        }
        if self
            .disabled_dll_thread_notifications
            .iter()
            .any(|handle| !self.modules.iter().any(|module| module.handle == *handle))
        {
            return Err("DLL thread notification opt-out has no loaded module".into());
        }
        for (hwnd, list) in &self.document_lists {
            if self.controls.get(*hwnd).is_none_or(|control| {
                control.class != controls::ControlClass::ListView
                    || control.list_items.len() != list.paths.len()
            }) {
                return Err("checkpoint document list has no matching list control".into());
            }
            if list.filters.len() > 64
                || list.paths.len() > 0x100000
                || list.directory.len() > 32768
                || list.directory.contains('\0')
                || list
                    .paths
                    .iter()
                    .any(|path| path.len() > 32768 || path.contains('\0'))
                || list.filters.iter().any(|patterns| {
                    patterns.len() > 256
                        || patterns
                            .iter()
                            .any(|pattern| pattern.len() > 32768 || pattern.contains('\0'))
                })
                || (!list.filters.is_empty()
                    && (list.filter_index == 0 || list.filter_index as usize > list.filters.len()))
            {
                return Err("checkpoint document list exceeds its supported extent".into());
            }
        }
        validate_dialog_units(&self.dialog_units, |hwnd| {
            self.window_rects.contains_key(&hwnd) || self.controls.panel(hwnd).is_some()
        })?;
        self.shell_registration.validate(&self.window_classes)?;
        self.taskbar_notifications
            .validate(&self.window_classes, self.shell_registration.taskbar)?;
        if self.keyboard_hook.is_some_and(|hook| {
            hook.callback & !1 == 0 || !self.schedule.contains_thread(hook.thread)
        }) {
            return Err("invalid checkpoint keyboard hook".into());
        }
        crate::window_aux::validate_hotkeys(
            &self.hotkeys,
            |window| self.window_threads.get(&window).copied(),
            |thread| self.schedule.contains_thread(thread),
        )?;
        crate::window_aux::validate_regions(&self.window_regions, |hwnd| {
            self.window_rects.contains_key(&hwnd)
                || self.controls.get(hwnd).is_some()
                || self.controls.panel(hwnd).is_some()
        })?;
        self.window_aux.validate(
            &self.heap,
            |hwnd| {
                (self.window_rects.contains_key(&hwnd)
                    || self.window_classes.contains_key(&hwnd)
                    || self.controls.get(hwnd).is_some()
                    || self.controls.panel(hwnd).is_some())
                .then(|| {
                    (
                        self.window_threads.get(&hwnd).copied().unwrap_or(0),
                        self.window_parents
                            .get(&hwnd)
                            .copied()
                            .or_else(|| self.controls.get(hwnd).map(|c| c.parent))
                            .unwrap_or(0),
                    )
                })
            },
            |thread| self.schedule.contains_thread(thread),
            |thread, thunk, sp| self.schedule.has_window_notify(thread, thunk, sp),
        )?;
        if self
            .clipboard
            .client
            .entries
            .values()
            .any(|entry| self.window_aux.owns(entry.pointer))
        {
            return Err("checkpoint global-memory block has multiple system owners".into());
        }
        let owner = |h: u32| {
            (self.window_rects.contains_key(&h)
                || self.window_classes.contains_key(&h)
                || self.controls.get(h).is_some()
                || self.controls.panel(h).is_some())
            .then(|| self.window_threads.get(&h).copied().unwrap_or(0))
        };
        self.carets
            .validate(owner, |t| self.schedule.contains_thread(t))?;
        self.property_sheets.validate(
            &self.heap,
            |h| owner(h).is_some(),
            |t| self.schedule.contains_thread(t),
        )?;
        let c = &self.classic_windows;
        let mut backing_dcs = std::collections::HashSet::new();
        let mut backing_bitmaps = std::collections::HashSet::new();
        for (&hwnd, &dc) in c.window_dcs.iter().chain(self.window_dcs.iter()) {
            let bitmap = self
                .gdi
                .window_backing_bitmap(dc)
                .ok_or("invalid checkpoint window DC")?;
            if owner(hwnd).is_none() || !backing_dcs.insert(dc) || !backing_bitmaps.insert(bitmap) {
                return Err("checkpoint window backing has multiple owners".into());
            }
        }
        self.gdi
            .validate_window_bitmap_owners(&backing_dcs, &backing_bitmaps)?;
        let mut unique = std::collections::HashSet::new();
        if c.menu_bars.len() > 4096
            || c.menu_bars.iter().any(|(h, b)| {
                owner(*h).is_none()
                    || !(0xfffc0000..0xfffd0000).contains(b)
                    || !self.gdi.has_shell_bar(*b, *h)
            })
            || c.z_order.len() > 4096
            || c.window_dcs.len() > 4096
            || self.window_dcs.len() > 4096
            || c.restored.len() > 4096
            || c.z_order
                .iter()
                .any(|h| owner(*h).is_none() || !unique.insert(*h))
            || c.restored
                .iter()
                .any(|(h, r)| owner(*h).is_none() || r.2 < 0 || r.3 < 0)
            || c.window_dcs
                .iter()
                .any(|(h, dc)| owner(*h).is_none() || self.gdi.window_backing_bitmap(*dc).is_none())
            || c.pressed
                .is_some_and(|(h, hit)| owner(h).is_none() || !matches!(hit, 3 | 8 | 9 | 20))
            || c.drag
                .is_some_and(|d| owner(d.hwnd).is_none() || !matches!(d.hit, 2 | 10..=17))
            || c.system_menu.is_some_and(|h| owner(h).is_none())
        {
            return Err("invalid checkpoint classic-window owner or state".into());
        }
        self.controls.validate_bars(&self.native_bars)?;
        self.toolbar_labels.validate(&self.controls)?;
        self.bar_extensions
            .validate(&self.controls, &self.shell_toolbars)?;
        self.gdi.validate_shell_layouts(&self.shell_layouts)?;
        self.command_bar_adornments.validate(&self.shell_layouts)?;
        let mut paint_handles = std::collections::HashSet::new();
        if self.paint_regions.len() > 1024
            || self
                .paint_regions
                .iter()
                .any(|(&(thread, hwnd, p), &region)| {
                    !self.schedule.contains_thread(thread)
                        || p == 0
                        || !self.gdi.has_region(region)
                        || !paint_handles.insert(region)
                        || self
                            .window_threads
                            .get(&hwnd)
                            .is_some_and(|&owner| owner != thread)
                })
        {
            return Err("invalid checkpoint USER paint-region owner".into());
        }
        self.controls.validate_updown(&self.updown)?;
        self.system_sounds
            .validate(|thread| self.schedule.contains_thread(thread))?;
        if let Some(interaction) = &self.modal_interaction {
            if self.modal.is_none() || !self.schedule.contains_thread(interaction.owner.0) {
                return Err("Missing modal interaction owner".into());
            }
            interaction.validate()?;
        }
        self.controls.validate_list_states(&self.list_states)?;
        self.controls
            .validate_list_selections(&self.list_selections)?;
        self.gdi
            .validate_list_callbacks(&self.list_callbacks, &self.controls, &self.heap)?;
        self.controls.validate_common(&self.common_controls)?;
        let mut control_buffers = std::collections::HashSet::new();
        let mut control_keys = std::collections::HashSet::new();
        if self.updown_frames.len() > controls::updown::MAX_FRAMES {
            return Err("checkpoint numeric callback quota exceeded".into());
        }
        for f in &self.updown_frames {
            if !self.schedule.contains_thread(f.thread)
                || !self
                    .heap
                    .has_allocation(f.scratch, controls::updown::SCRATCH_BYTES)
                || !control_buffers.insert(f.scratch)
                || self.window_aux.owns(f.scratch)
                || self.clipboard.client.owns(f.scratch)
                || !control_keys.insert((f.thread, f.thunk, f.frame.sp))
                || f.resize.len() > 2
                || (f.stage == controls::updown::Stage::Resize
                    && !self
                        .schedule
                        .has_window_notify(f.thread, f.thunk, f.frame.sp))
            {
                return Err("invalid checkpoint numeric-control continuation".into());
            }
        }
        if self.common_frames.len() > controls::common::MAX_FRAMES {
            return Err("checkpoint common-control callback quota exceeded".into());
        }
        for f in &self.common_frames {
            if !self.schedule.contains_thread(f.thread)
                || !self
                    .heap
                    .has_allocation(f.scratch, controls::common::SCRATCH_BYTES)
                || !control_buffers.insert(f.scratch)
                || self.window_aux.owns(f.scratch)
                || self.clipboard.client.owns(f.scratch)
                || !control_keys.insert((f.thread, f.thunk, f.frame.sp))
                || f.stage > 1
                || f.pending.len() > 4096
                || f.old_item
                    .iter()
                    .chain(f.pending.iter())
                    .any(|i| i.handle == 0 || i.handle >= controls::common::TREE_ROOT)
            {
                return Err("invalid checkpoint common-control continuation".into());
            }
        }
        self.clipboard.client.validate(&self.heap)?;
        if self.clipboard.shared.is_some() != domain.is_none() {
            return Err("checkpoint clipboard domain does not match restore mode".into());
        }
        self.controls.validate_edits(&self.edit_controls)?;
        self.controls.validate_checks(&self.indeterminate_checks)?;
        let mut creation_buffers = std::collections::HashSet::new();
        for (&(thread, sp, hwnd), &buffer) in &self.window_create_scratch {
            let active = self
                .create_frame
                .into_iter()
                .map(|f| (f, self.create_frame_hwnd))
                .chain(
                    self.create_frame_stack
                        .iter()
                        .map(|(f, _, hwnd)| (*f, *hwnd)),
                )
                .any(|(f, h)| f.thread == thread && f.sp == sp && h == hwnd);
            if !active || !creation_buffers.insert(buffer) || !self.heap.has_allocation(buffer, 64)
            {
                return Err("invalid window creation scratch owner".into());
            }
        }

        self.timed_send.validate(&self.schedule)?;
        self.fibers.validate(&self.heap, &self.schedule)?;
        if self
            .nonvolatile_vfp
            .keys()
            .any(|&thread| !self.schedule.contains_thread(thread))
        {
            return Err("Invalid saved floating-point owner".into());
        }
        self.com_errors.validate(
            &self.heap,
            |t| self.schedule.contains_thread(t),
            |p| {
                self.com_streams.objects.contains_key(&p)
                    || self.com_streams.backings.values().any(|b| b.handle == p)
                    || self.com_bindings.objects.contains_key(&p)
                    || self.native_com.scopes.contains_key(&p)
                    || self.native_com.scopes.values().any(|s| s.temporary == p)
                    || self.window_aux.owns(p)
                    || self.clipboard.client.owns(p)
                    || control_buffers.contains(&p)
                    || creation_buffers.contains(&p)
            },
        )?;
        self.com_streams.validate(&self.heap)?;
        self.com_bindings.validate(&self.heap)?;
        self.native_com.validate(
            &self.heap,
            |t| self.schedule.contains_thread(t),
            |m| self.modules.iter().any(|x| x.handle == m && x.attached),
            |p, t, sp| {
                self.dynamic_exports.values().any(|e| {
                    e.iter().any(|(k, v)| {
                        k.starts_with(&format!("__PocketHLE_WinCE_Frame:{t}:{sp:08x}:")) && *v == p
                    })
                })
            },
        )?;
        crate::com::validate_owners(
            &self.native_com,
            &self.com_streams,
            &self.com_bindings,
            |p| {
                self.com_errors.owns(p)
                    || self.window_aux.owns(p)
                    || self.clipboard.client.owns(p)
                    || control_buffers.contains(&p)
                    || creation_buffers.contains(&p)
            },
        )?;
        let other_com_owner = |p| {
            self.com_errors.owns(p)
                || (self.com_streams.objects.contains_key(&p)
                    || self.com_streams.backings.values().any(|b| b.handle == p))
                || self.com_bindings.objects.contains_key(&p)
                || self.native_com.scopes.contains_key(&p)
                || self.native_com.scopes.values().any(|s| s.temporary == p)
                || self.window_aux.owns(p)
                || self.clipboard.client.owns(p)
                || control_buffers.contains(&p)
                || creation_buffers.contains(&p)
        };
        self.automation.validate(&self.heap, |p| {
            other_com_owner(p) || self.automation_arrays.contains_key(&p)
        })?;
        if self.automation_arrays.len() > crate::automation::MAX_OBJECTS
            || self.automation_arrays.iter().any(|(&pointer, array)| {
                other_com_owner(pointer)
                    || array
                        .allocation_size()
                        .is_none_or(|size| !self.heap.has_allocation(pointer, size))
            })
        {
            return Err("invalid Automation array allocation".into());
        }
        self.console
            .validate(&self.schedule, &self.window_classes)?;
        crate::device_settings::validate_checkpoint(
            &self.device_settings,
            &self.control_panel,
            &self.schedule,
            &self.controls,
            &self.window_classes,
        )?;
        if let Some((thread, thunk, sp, frame)) = self.console.callback {
            let root = format!("__PocketHLE_WinCE_Frame:{thread}:{sp:08x}:{thunk:08x}");
            if !self.heap.has_allocation(frame, 256)
                || !self
                    .dynamic_exports
                    .values()
                    .any(|e| e.get(&root) == Some(&frame))
            {
                return Err("console callback has no canonical WinCE frame".into());
            }
        }
        if self
            .image_metadata
            .slots
            .values()
            .any(|slot| self.free_module_bases.contains(slot))
        {
            return Err("saved module slot is both allocated and free".into());
        }
        self.image_metadata.validate(&self.modules)?;
        let contains = |(base, size): (u32, u32), address: u32, length: u32| {
            address >= base
                && u64::from(address) + u64::from(length) <= u64::from(base) + u64::from(size)
        };
        if self.ce_function_tables.len() > self.modules.len() + 1
            || self
                .ce_function_tables
                .iter()
                .any(|(&owner, &(table, size))| {
                    table & 3 != 0
                        || size == 0
                        || size & 7 != 0
                        || if owner == self.image_base {
                            !contains((self.image_base, self.image_size), table, size)
                        } else {
                            !self.modules.iter().any(|m| {
                                m.base == owner
                                    && !self.image_metadata.datafiles.contains(&owner)
                                    && m.resident_regions
                                        .iter()
                                        .any(|&range| contains(range, table, size))
                            })
                        }
                })
        {
            return Err("invalid CE exception function table range".into());
        }

        self.typed_cedb.validate()?;
        if self.sip_default_rect.is_some_and(|[l, t, r, b]| {
            l < 0 || t < 0 || r <= l || b <= t || r > 16384 || b > 16384
        }) {
            return Err("invalid saved SIP default rectangle".into());
        }
        self.ce_services.validate()?;
        if self
            .ce_runtime
            .power_calls
            .values()
            .any(|g| !self.ce_services.valid_power_generation(*g))
        {
            return Err("invalid saved power-call generation".into());
        }
        self.ce_runtime.validate(
            |t| self.schedule.contains_thread(t),
            |m| {
                m == self.image_base
                    || self.modules.iter().any(|x| x.base == m)
                    || self.dynamic_exports.contains_key(&m)
            },
        )?;
        self.crypto.validate_snapshot()?;
        self.msxml.validate_snapshot()?;
        self.sdl.validate_snapshot()?;
        self.menu_drawing.validate_archive(
            &self.gdi,
            &self.menu_items,
            &self.heap,
            |thread, hwnd| {
                (self.window_classes.contains_key(&hwnd)
                    || self.controls.get(hwnd).is_some()
                    || self.controls.panel(hwnd).is_some())
                    && self.schedule.contains_thread(thread)
            },
            &self.dynamic_exports,
        )?;

        gdi::validate_resource_strings(
            &self.resource_strings,
            |p| self.heap.allocation_size(p),
            |source| {
                resource_source_exists(self.image_base, self.image_size, &self.modules, source)
            },
        )?;

        if self.mappings.is_none()
            && self
                .handles
                .owned_objects()
                .any(|object| matches!(object, handles::HandleObject::Mapping(_)))
        {
            return Err("checkpoint is missing its WinCE mappings".into());
        }
        let mapping_files = self
            .mappings
            .as_ref()
            .map(|mapping| mapping.file_handles())
            .unwrap_or_default();
        let ram = state.memory_division.clone();
        let store_pages = match (self.memory_profile, ram.as_ref()) {
            (None, None) => None,
            (Some((saved_total, saved_store)), Some(ram))
                if saved_total == ram.snapshot().total_pages =>
            {
                Some(saved_store)
            }
            _ => return Err("saved device RAM capacity differs from the launch profile".into()),
        };
        state.heap = Heap::new(self.image_base, 1);
        if let (Some(store_pages), Some(ram)) = (store_pages, ram.as_ref()) {
            if ram.store_pages() != store_pages {
                ram.resize(store_pages).map_err(|error| {
                    format!("cannot restore the saved device RAM split: {error:?}")
                })?;
            }
        }
        state.heap = self.heap.restore(ram).map_err(|error| error.to_string())?;
        state.vfs.prepare_metadata(self.file_metadata)?;
        state.vfs.prepare_console(self.console_devices);
        state
            .vfs
            .restore_file_snapshot_with_mappings(self.vfs, &mapping_files)?;
        if self.crt_stream_eof.iter().any(|&h| !state.vfs.is_open(h)) {
            return Err("invalid saved CRT EOF stream".into());
        }
        state.crt_stream_eof = self.crt_stream_eof;
        self.cedb.restore(&mut state.cedb, &mut state.vfs)?;
        self.typed_cedb
            .restore(&mut state.cedb.generic, &mut state.vfs)?;
        validate_gprs_ras_entry(self.gprs_ras_entry.as_deref())?;
        if self.gprs_ras_entry.is_some()
            && state.internet.gprs_shell_network_available() != Some(true)
        {
            return Err(
                "cannot restore GPRS RAS entry without the configured HTTP provider".into(),
            );
        }
        self.internet.restore(&mut state.internet)?;
        state.internet.notifications = self.internet_notifications;
        state
            .internet
            .restore_response_files(self.internet_response_files)?;
        state.internet.gprs_ras_entry = self.gprs_ras_entry;
        state.registry.restore_process_snapshot(self.registry);
        state.com.native = self.native_com;
        state.com.errors = self.com_errors;
        state.com.streams = self.com_streams;
        state.com.bindings = self.com_bindings;
        state.com.automation = self.automation.restore()?;
        state.com.automation.arrays = self.automation_arrays;
        state.console = self.console;
        state.control_panel = self.control_panel;
        state.device_settings = self.device_settings;
        state.timed_send = self.timed_send;
        state.fibers = self.fibers;
        state.guest_nonvolatile_vfp = self.nonvolatile_vfp;
        state.crypto = self.crypto;
        state.msxml = self.msxml;
        state.sdl = self.sdl;
        state.serial_ports = self.serial.restore(&state.vfs)?;
        state.audio = self
            .audio
            .restore_with_shared_mas(domain.map(|domain| &domain.mas))?;
        let coordinated = self.handles.is_device_process();
        state.object_handles = self.handles.restore(&state.vfs, &state.audio)?;
        self.cedb_notifications.validate(
            &state.cedb.generic.cursors,
            &self.window_procs,
            |pointer| state.heap.msize(pointer),
        )?;
        let notification_table = match domain {
            Some(domain) => domain
                .process_table(state.object_handles.process_id())
                .ok_or("CEDB notification process is missing from the device")?,
            None => state.object_handles.clone(),
        };
        notification_table.restore_cedb_notifications(self.cedb_notifications)?;
        if !coordinated {
            state.object_handles.validate_services(&self.ce_services)?;
        }
        state.object_handles.services.restore(self.ce_services)?;
        if !coordinated {
            state.object_handles.services.finish_restore()?;
        }
        state.ce_runtime = self.ce_runtime;
        state.ce_runtime.exception_handler = self.ce_exception_handler;
        state.ce_runtime.exception_filter = self.ce_exception_filter;
        state.ce_version = self.ce_version;
        state.shell_registration = self.shell_registration;
        state.shell_registration.taskbar_notifications = self.taskbar_notifications;
        if let Some(shared) = self.clipboard.shared {
            state.object_handles.restore_clipboard(shared)?;
            state
                .object_handles
                .with_clipboard(|clipboard, pid| {
                    clipboard.validate_process_threads(pid, |thread| {
                        self.schedule.contains_thread(thread)
                    })?;
                    self.clipboard
                        .client
                        .validate_revision(clipboard.revision())
                })
                .map_err(|error| error.to_string())??;
        }
        let mut gdi = self.gdi.restore()?;
        self.font_sources.restore(&mut gdi)?;
        self.image_state.validate_window(|hwnd| {
            self.window_rects.contains_key(&hwnd)
                || self.controls.get(hwnd).is_some()
                || self.controls.panel(hwnd).is_some()
        })?;
        self.image_state.restore(&mut gdi)?;
        self.menu_drawing.restore(&mut gdi);
        gdi.resource_strings = self.resource_strings;
        state.gdi = gdi;
        for (hwnd, toolbar) in &self.shell_toolbars {
            let bar = state
                .gdi
                .shell_menus
                .bars
                .get(hwnd)
                .ok_or("saved toolbar has no shell window")?;
            let items = self
                .menu_items
                .get(&bar.menu)
                .ok_or("saved toolbar has no menu projection")?;
            toolbar.validate(&state.gdi, items.len())?;
        }
        state.gdi.shell_toolbars = self.shell_toolbars;
        state.framebuffer = self.display.restore()?;
        state.framebuffer.directdraw.main_panel_lock = self.main_panel_lock;
        self.schedule
            .restore(state)
            .map_err(|error| error.to_string())?;
        state.zlib_streams = self.zlib.restore_snapshot()?;
        state.module_path = self.module_path;
        state.process_launch_enabled = self.process_launch_enabled;
        state.child_processes = self.family.children;
        state.pending_process_launch = self.family.pending;
        state.suspended_process_launch = self.family.suspended;
        for request in state
            .pending_process_launch
            .iter_mut()
            .chain(state.suspended_process_launch.iter_mut())
        {
            request.executable = state
                .vfs
                .resolve(&request.guest_path)
                .ok_or("saved pending process executable is missing")?;
        }
        state.scheduled_process_launches = self.family.scheduled;
        state.process_launch_results = self.family.results;
        state.command_line_cache = self.command_line_cache;
        state.command_line = self.command_line;
        state.next_process_id = self.next_process_id;
        state.random_seed = self.random_seed;
        state.resources = self.resources;
        state.image_base = self.image_base;
        state.image_size = self.image_size;
        state.image_entry = self.image_entry;
        state.dynamic_exports = self.dynamic_exports;
        state.image_imports = self.image_imports;
        state.gles_local_ordinals = self.gles_local_ordinals;
        state.runtime_thunks = self.runtime_thunks;
        state.module_attach_frames = self.module_attach_frames;
        state.static_module_roots = self.static_module_roots;
        state.disabled_dll_thread_notifications = self.disabled_dll_thread_notifications;
        state.dll_notification_frame = self.dll_notification_frame;
        state.next_module_handle = self.next_module_handle;
        state.modules = self.modules;
        state.image_metadata = self.image_metadata;
        state.image_metadata.ce_function_tables = self.ce_function_tables;
        state
            .object_handles
            .set_process_version(state.image_metadata.process_version)?;
        state.next_module_base = self.next_module_base;
        state.free_module_bases = self.free_module_bases;
        state.fb_mapped = self.fb_mapped;
        state.guest_fb_pitch = self.guest_fb_pitch;
        state.direct_fb_frames = self.direct_fb_frames;
        // A cold frontend publishes the captured CPU image before observing
        // subsequent guest writes. Pending host upload work is not guest state.
        state.pending_gapi_copy = false;
        state.gapi_column_major = self.gapi_column_major;
        state.gx_last_pushed_counter = self.gx_last_pushed_counter;
        state.gx_suspended = self.gx_suspended;
        state.gx_input_open = self.gx_input_open;
        state.all_keys = self.all_keys;
        state.hardware_keyboard_disabled = self.hardware_keyboard_disabled;
        state.gx_draw_active = self.gx_draw_active;
        state.gx_draw_thread = self.gx_draw_thread;
        state.gx_explicit_present = self.gx_explicit_present;
        state.gx_guest_signature = self.gx_guest_signature;
        state.gles_strings = self.gles_strings;
        state.wnd_proc = self.wnd_proc;
        state.window_class_procs = self.window_class_procs;
        state.window_background = self.window_background;
        state.window_background_erase_pending = self.window_background_erase_pending;
        state.pending_create = self.pending_create;
        state.pending_startup = self.pending_startup;
        state.find_handles = self.find_handles;
        state.next_find_handle = self.next_find_handle;
        state.window_procs = self.window_procs;
        state.window_userdata = self.window_userdata;
        state.window_classes = self.window_classes;
        state.window_titles = self.window_titles;
        state.window_class_controls = self.window_class_controls;
        state.control_class_prototypes = self.control_class_prototypes;
        state.window_styles = self.window_styles;
        state.window_parents = self.window_parents;
        state.window_threads = self.window_threads;
        state.window_input_contexts = self.window_input_contexts;
        state.input_contexts = self.input_contexts;
        state.paint_regions = self.paint_regions;
        state.window_rects = self.window_rects;
        state.window_dcs = self.window_dcs;
        state.window_visibility = self.window_visibility;
        state.window_user_data = self.window_user_data;
        state.synthetic_create_sent = self.synthetic_create_sent;
        state.synthetic_size_sent = self.synthetic_size_sent;
        state.create_frame = self.create_frame;
        state.create_frame_hwnd = self.create_frame_hwnd;
        state.create_frame_stack = self.create_frame_stack;
        state.window_create_scratch = self.window_create_scratch;
        state.create_stage = self.create_stage;
        state.dialog_frame = self.dialog_frame;
        state.dialog_frame_hwnd = self.dialog_frame_hwnd;
        state.active_window = self.active_window;
        state.window_ids = self.window_ids;
        state.scroll_info = self.scroll_info;
        // Early checkpoints stored the previous callback in a private extra slot.
        // Consume it once. Guest window data is never used for this at runtime.
        self.window_extra.retain(|&(hwnd, index), value| {
            if index != i32::MIN {
                return true;
            }
            if state.window_procs.contains_key(&hwnd) {
                self.previous_window_adapters.entry(hwnd).or_insert(*value);
            }
            false
        });
        state.previous_window_adapters = self.previous_window_adapters;
        state.window_extra = self.window_extra;
        state.dialog_default_frames = self.dialog_default_frames;
        state.dialog_frame_stack = self.dialog_frame_stack;
        state.parked_dialog_callbacks = self.parked_dialog_callbacks;
        state.window_destroy_frames = self.window_destroy_frames;
        state.control_notify_frames = self.control_notify_frames;
        state.gesture_frames = self.gesture_frames;
        state.dialog_key_frames = self.dialog_key_frames;
        state.accelerator_frames = self.accelerator_frames;
        state.shell_status = self.shell_status;
        state.status_bar = self.status_bar;
        state.controls = self.controls;
        for &hwnd in state.window_procs.keys() {
            if state.is_broadcast_window(hwnd) {
                notification_table.set_broadcast_window(hwnd, true);
            }
        }
        state.controls.ime_compositions = self.ime_compositions;
        state.refresh_double_click_time();
        state.controls.doc_lists = self.document_lists;
        state.controls.restore_bars(self.native_bars);
        self.toolbar_labels.restore(&mut state.controls);
        self.bar_extensions
            .restore(&mut state.controls, &mut state.gdi);
        state.gdi.shell_menus.restore_layouts(self.shell_layouts);
        state.gdi.shell_menus.command_bar_adornments = self.command_bar_adornments;
        state.controls.restore_common(self.common_controls);
        for (hwnd, selection) in self.list_selections {
            state.controls.get_mut(hwnd).unwrap().list_selection = Some(selection);
        }
        for (hwnd, states) in self.list_states {
            state.controls.get_mut(hwnd).unwrap().list_states = states;
        }
        self.list_callbacks
            .restore(&mut state.controls, &mut state.gdi.list_paint_frames);
        state.system_sounds = self.system_sounds;
        state.controls.common_frames = self.common_frames;
        state.controls.restore_updown(self.updown);
        state.controls.updown_frames = self.updown_frames;
        state.clipboard = self.clipboard.client;
        state.window_aux = self.window_aux;
        state.window_aux.regions = self.window_regions;
        state.window_aux.hotkeys = self.hotkeys;
        state.window_aux.keyboard_hook = self.keyboard_hook;
        state.property_sheets = self.property_sheets;
        state.window_aux.dialog_units = self.dialog_units;
        state.window_aux.carets = self.carets;
        for c in state.window_aux.carets.threads.values_mut() {
            c.epoch = std::time::Instant::now();
        }
        state.window_aux.classic = self.classic_windows;
        state.window_aux.classic.last_stamp = None;
        state.window_aux.classic.checked_at = None;
        state.controls.restore_edits(self.edit_controls);
        state.controls.restore_checks(self.indeterminate_checks);
        state.modal = self.modal;
        if let (Some(modal), Some(interaction)) = (&mut state.modal, self.modal_interaction) {
            modal.interaction = interaction;
        }
        state.local_document = self.local_document.map(|navigation| {
            Box::new(local_document::Document {
                navigation,
                view: None,
            })
        });
        state.shell_keyboard = self.shell_keyboard;
        state.shell_keyboard.default_sip_rect = self.sip_default_rect;
        state.message_box_spins = self.message_box_spins;
        state.modal_dialog = self.modal_dialog;
        state.gapi_keys_queried = self.gapi_keys_queried;
        state.pocketpc_processor = self.pocketpc_processor;
        state.gapi_action_key = self.gapi_action_key;
        state.legacy_winsock = self.legacy_winsock;
        state.ipv4 = ipv4;
        state.notification_icons = self.notification_icons;
        state.winsock_last_errors = self.winsock_last_errors;
        state.gz_files = self.gz_files;
        state.msg_queues = self.msg_queues;
        state.next_msg_queue_handle = self.next_msg_queue_handle;
        state.registry_notifications = self.registry_notifications;
        state.power_notifications = self.power_notifications;
        state.device_notification_queues = self.device_notification_queues;
        state.next_device_notification = self.next_device_notification;
        state.battery_alerts = self.battery_alerts;
        state.menus = self.menus;
        state.menu_items = self.menu_items;
        state.window_menus = self.window_menus;
        state.next_menu_handle = self.next_menu_handle;
        state.sub_menus = self.sub_menus;
        let mut mappings = self.mappings;
        if !self.view_protections.is_empty() {
            mappings
                .as_mut()
                .ok_or("missing views for page protections")?
                .protections = self.view_protections;
        }
        Ok(mappings)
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
