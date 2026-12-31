//! Apply a validated checkpoint in dependency order. A failure can leave the
//! destination partially initialized. Callers must discard that destination.
use super::*;

// Only direct moves with identical field names belong here. Keep conversions,
// validation and operations with side effects visible at the call site.
macro_rules! move_fields {
    ($source:ident => $target:ident; $($field:ident),+ $(,)?) => {
        $($target.$field = $source.$field;)+
    };
}

impl KernelSnapshot {
    pub(super) fn install(
        mut self,
        state: &mut KernelState,
        domain: Option<&DeviceRestoreDomain>,
        ipv4: ipv4::State,
    ) -> Result<Option<file_mapping::MappingSnapshot>, String> {
        let mapping_files = self
            .mappings
            .as_ref()
            .map(|mapping| mapping.file_handles())
            .unwrap_or_default();
        restore_heap(state, self.memory_profile, self.image_base, self.heap)?;
        state.vfs.prepare_metadata(self.file_metadata)?;
        state.vfs.prepare_console(self.console_devices);
        state
            .vfs
            .restore_file_snapshot_with_mappings(self.vfs, &mapping_files)?;
        if self.crt_stream_eof.iter().any(|&h| !state.vfs.is_open(h)) {
            return Err("invalid saved CRT EOF stream".into());
        }
        state.stream_flags.eof = self.crt_stream_eof;
        self.cedb.restore(&mut state.cedb, &mut state.vfs)?;
        self.typed_cedb
            .restore(&mut state.cedb.generic, &mut state.vfs)?;
        restore_internet(
            state,
            self.gprs_ras_entry,
            self.internet,
            self.internet_notifications,
            self.internet_response_files,
        )?;
        state.registry.restore_process_snapshot(self.registry);
        state.com.native = self.native_com;
        state.com.errors = self.com_errors;
        state.com.streams = self.com_streams;
        state.com.bindings = self.com_bindings;
        state.com.automation = self.automation.restore()?;
        state.com.automation.arrays = self.automation_arrays;
        move_fields!(self => state;
            console, control_panel, device_settings, timed_send, fibers,
        );
        state.guest_nonvolatile_vfp = self.nonvolatile_vfp;
        move_fields!(self => state;
            crypto, msxml, sdl,
        );
        state.serial_ports = self.serial.restore(&state.vfs)?;
        state.audio = self
            .audio
            .restore_with_shared_mas(domain.map(|domain| &domain.mas))?;
        let notification_table = restore_services(
            state,
            domain,
            self.handles,
            self.cedb_notifications,
            &self.window_procs,
            self.ce_services,
        )?;
        state.ce_runtime = self.ce_runtime;
        state.ce_runtime.exception_handler = self.ce_exception_handler;
        state.ce_runtime.exception_filter = self.ce_exception_filter;
        state.ce_version = self.ce_version;
        state.shell_registration = self.shell_registration;
        state.shell_registration.taskbar_notifications = self.taskbar_notifications;
        restore_clipboard(state, &mut self.clipboard, &self.schedule)?;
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
        restore_toolbars(state, self.shell_toolbars, &self.menu_items)?;
        state.framebuffer = self.display.restore()?;
        state.framebuffer.directdraw.main_panel_lock = self.main_panel_lock;
        self.schedule
            .restore(state)
            .map_err(|error| error.to_string())?;
        state.zlib_streams = self.zlib.restore_snapshot()?;
        state.module_slots = crate::ModuleSlots {
            next: self.next_module_base,
            free: self.free_module_bases,
        };
        state.searches = crate::FileSearches {
            remaining: self.find_handles,
            next: self.next_find_handle,
        };
        state.dialog_callbacks = DialogCallbackState {
            frame: self.dialog_frame,
            hwnd: self.dialog_frame_hwnd,
            stack: self.dialog_frame_stack,
            defaults: self.dialog_default_frames,
        };
        state.device_subscriptions = crate::runtime_tables::DeviceSubscriptions {
            queues: self.device_notification_queues,
            next: self.next_device_notification,
        };
        state.module_path = self.module_path;
        state.launches.enabled = self.process_launch_enabled;
        self.family.install(state)?;
        move_fields!(self => state;
            command_line_cache, command_line, next_process_id, random_seed, resources,
            image_base, image_size, image_entry, dynamic_exports, image_imports,
            gles_local_ordinals, runtime_thunks, module_attach_frames, static_module_roots,
            disabled_dll_thread_notifications, dll_notification_frame, next_module_handle,
            modules, image_metadata,
        );
        state.image_metadata.ce_function_tables = self.ce_function_tables;
        state
            .object_handles
            .set_process_version(state.image_metadata.process_version)?;
        state.creation = crate::WindowCreation {
            frame: self.create_frame,
            hwnd: self.create_frame_hwnd,
            stack: self.create_frame_stack,
            scratch: self.window_create_scratch,
            stage: self.create_stage,
        };
        // A cold host has no outstanding upload, even if the guest was drawing.
        state.display_sync = crate::DisplaySync {
            pending_foreground_parent: self.pending_foreground_parent,
            pending_copy: false,
            direct_frames: self.direct_fb_frames,
            column_major: self.gapi_column_major,
            pushed_revision: self.gx_last_pushed_counter,
            drawing: self.gx_draw_active,
            suspended: self.gx_suspended,
            input_open: self.gx_input_open,
            owner: self.gx_draw_thread,
            explicit_present: self.gx_explicit_present,
            signature: self.gx_guest_signature,
        };
        move_fields!(self => state;
            fb_mapped, guest_fb_pitch, all_keys, hardware_keyboard_disabled, gles_strings, wnd_proc, window_class_procs, window_background,
            window_background_erase_pending, pending_create, pending_startup,
            window_procs, window_userdata, window_classes, window_titles,
            window_class_controls, control_class_prototypes, window_styles, window_parents,
            window_threads, window_input_contexts, input_contexts, paint_regions, window_rects,
            window_dcs, window_visibility, window_user_data, synthetic_create_sent,
            synthetic_size_sent, active_window,
            window_ids, scroll_info,
        );
        migrate_window_adapters(
            &state.window_procs,
            &mut self.window_extra,
            &mut self.previous_window_adapters,
        );
        move_fields!(self => state;
            previous_window_adapters, window_extra,
            parked_dialog_callbacks, window_destroy_frames, control_notify_frames,
            gesture_frames, dialog_key_frames, accelerator_frames, shell_status, status_bar,
            controls,
        );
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
        move_fields!(self => state;
            message_box_spins, modal_dialog, gapi_keys_queried, pocketpc_processor,
            gapi_action_key, legacy_winsock,
        );
        state.ipv4 = ipv4;
        move_fields!(self => state;
            notification_icons, winsock_last_errors, gz_files, msg_queues,
            next_msg_queue_handle, registry_notifications, power_notifications,
              battery_alerts, menus,
            menu_items, window_menus, next_menu_handle, sub_menus,
        );
        state.object_handles.relink_queues(&mut state.msg_queues)?;
        finish_mappings(self.mappings, self.view_protections)
    }
}

// Record 0x0209 is optional and decoded separately from the mapped views.
fn finish_mappings(
    mut mappings: Option<file_mapping::MappingSnapshot>,
    protections: std::collections::BTreeMap<u32, u32>,
) -> Result<Option<file_mapping::MappingSnapshot>, String> {
    if !protections.is_empty() {
        mappings
            .as_mut()
            .ok_or("missing views for page protections")?
            .protections = protections;
    }
    Ok(mappings)
}

fn restore_heap(
    state: &mut KernelState,
    profile: Option<(u32, u32)>,
    image_base: u32,
    heap: HeapSnapshot,
) -> Result<(), String> {
    let ram = state.memory_division.clone();
    let store_pages = match (profile, ram.as_ref()) {
        (None, None) => None,
        (Some((saved_total, saved_store)), Some(ram))
            if saved_total == ram.snapshot().total_pages =>
        {
            Some(saved_store)
        }
        _ => return Err("saved device RAM capacity differs from the launch profile".into()),
    };
    state.heap = Heap::new(image_base, 1);
    if let (Some(store_pages), Some(ram)) = (store_pages, ram.as_ref()) {
        if ram.store_pages() != store_pages {
            ram.resize(store_pages)
                .map_err(|error| format!("cannot restore the saved device RAM split: {error:?}"))?;
        }
    }
    state.heap = heap.restore(ram).map_err(|error| error.to_string())?;
    Ok(())
}

fn restore_internet(
    state: &mut KernelState,
    gprs_ras_entry: Option<String>,
    internet: internet::InternetSnapshot,
    internet_notifications: HashMap<u32, internet::Notification>,
    internet_response_files: internet::ResponseFiles,
) -> Result<(), String> {
    validate_gprs_ras_entry(gprs_ras_entry.as_deref())?;
    if gprs_ras_entry.is_some() && state.internet.gprs_shell_network_available() != Some(true) {
        return Err("cannot restore GPRS RAS entry without the configured HTTP provider".into());
    }
    internet.restore(&mut state.internet)?;
    state.internet.notifications = internet_notifications;
    state
        .internet
        .restore_response_files(internet_response_files)?;
    state.internet.gprs_ras_entry = gprs_ras_entry;
    Ok(())
}

fn restore_clipboard(
    state: &mut KernelState,
    clipboard_snapshot: &mut crate::clipboard::Snapshot,
    schedule: &ScheduleSnapshot,
) -> Result<(), String> {
    if let Some(shared) = clipboard_snapshot.shared.take() {
        state.object_handles.restore_clipboard(shared)?;
        state
            .object_handles
            .with_clipboard(|clipboard, pid| {
                clipboard
                    .validate_process_threads(pid, |thread| schedule.contains_thread(thread))?;
                clipboard_snapshot
                    .client
                    .validate_revision(clipboard.revision())
            })
            .map_err(|error| error.to_string())??;
    }
    Ok(())
}

fn restore_toolbars(
    state: &mut KernelState,
    shell_toolbars: HashMap<u32, shell_menu::Toolbar>,
    menu_items: &HashMap<u32, Vec<MenuItem>>,
) -> Result<(), String> {
    for (hwnd, toolbar) in &shell_toolbars {
        let bar = state
            .gdi
            .shell_menus
            .bars
            .get(hwnd)
            .ok_or("saved toolbar has no shell window")?;
        let items = menu_items
            .get(&bar.menu)
            .ok_or("saved toolbar has no menu projection")?;
        toolbar.validate(&state.gdi, items.len())?;
    }
    state.gdi.shell_toolbars = shell_toolbars;
    Ok(())
}

impl ProcessFamily {
    fn install(self, state: &mut KernelState) -> Result<(), String> {
        state.child_processes = self.children;
        state.launches.pending = self.pending;
        state.launches.suspended = self.suspended;
        for request in state
            .launches
            .pending
            .iter_mut()
            .chain(state.launches.suspended.iter_mut())
        {
            request.executable = state
                .vfs
                .resolve(&request.guest_path)
                .ok_or("saved pending process executable is missing")?;
        }
        state.launches.scheduled = self.scheduled;
        state.launches.replies = self.results;
        Ok(())
    }
}

fn restore_services(
    state: &mut KernelState,
    domain: Option<&DeviceRestoreDomain>,
    handles: handles::HandleSnapshot,
    notifications: cedb::notifications::ProcessNotifications,
    window_procs: &HashMap<u32, u32>,
    services: crate::ce_services::Snapshot,
) -> Result<handles::HandleTable, String> {
    let coordinated = handles.is_device_process();
    state.object_handles = handles.restore(&state.vfs, &state.audio)?;
    notifications.validate(&state.cedb.generic.cursors, window_procs, |pointer| {
        state.heap.msize(pointer)
    })?;
    let notification_table = match domain {
        Some(domain) => domain
            .process_table(state.object_handles.process_id())
            .ok_or("CEDB notification process is missing from the device")?,
        None => state.object_handles.clone(),
    };
    notification_table.restore_cedb_notifications(notifications)?;
    if !coordinated {
        state.object_handles.validate_services(&services)?;
    }
    state.object_handles.services.restore(services)?;
    if !coordinated {
        state.object_handles.services.finish_restore()?;
    }
    Ok(notification_table)
}

fn migrate_window_adapters(
    procs: &HashMap<u32, u32>,
    extra: &mut HashMap<(u32, i32), u32>,
    adapters: &mut HashMap<u32, u32>,
) {
    // Early checkpoints stored the previous callback in a private extra slot.
    // Consume it once. Guest window data is never used for this at runtime.
    extra.retain(|&(hwnd, index), value| {
        if index != i32::MIN {
            return true;
        }
        if procs.contains_key(&hwnd) {
            adapters.entry(hwnd).or_insert(*value);
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::{finish_mappings, migrate_window_adapters, HashMap};

    #[test]
    fn protections_require_a_mapping_record() {
        assert!(finish_mappings(None, Default::default()).unwrap().is_none());
        assert_eq!(
            finish_mappings(None, [(4096, 4)].into()).err().as_deref(),
            Some("missing views for page protections")
        );
    }

    #[test]
    fn migration_consumes_private_slots_without_overwriting_newer_adapters() {
        let procs = HashMap::from([(1, 10), (2, 20)]);
        let mut adapters = HashMap::from([(2, 99)]);
        let mut extra = HashMap::from([
            ((1, i32::MIN), 11),
            ((2, i32::MIN), 22),
            ((3, i32::MIN), 33),
            ((1, -1), 44),
        ]);
        for _ in 0..2 {
            migrate_window_adapters(&procs, &mut extra, &mut adapters);
            assert_eq!(adapters, HashMap::from([(1, 11), (2, 99)]));
            assert_eq!(extra, HashMap::from([((1, -1), 44)]));
        }
    }
}
