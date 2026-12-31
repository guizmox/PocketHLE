//! Read-only checks in checkpoint error order. Live resources are checked during installation.
use super::*;
use std::collections::HashSet;

impl KernelSnapshot {
    pub(super) fn validate_restore(
        &self,
        state: &KernelState,
        domain: Option<&DeviceRestoreDomain>,
    ) -> Result<(), String> {
        // Process IDs are allocated monotonically within the device. A parent
        // can exit before a child's first window appears.
        if self
            .pending_foreground_parent
            .is_some_and(|parent| parent == 0 || parent >= self.process_id())
        {
            return Err("invalid saved foreground parent".into());
        }
        self.validate_thread_bindings(state)?;
        self.validate_document_lists()?;
        self.validate_window_aux()?;
        self.validate_window_owners()?;
        self.validate_control_state()?;
        let control_buffers = self.validate_continuations()?;
        let creation_buffers = self.validate_creation_buffers(domain)?;
        self.validate_execution_state()?;
        self.validate_com_storage(&control_buffers, &creation_buffers)?;
        self.validate_console_state()?;
        self.validate_module_ranges()?;
        self.validate_runtime_state()?;
        self.validate_graphics_and_mappings()
    }

    fn validate_thread_bindings(&self, state: &KernelState) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_document_lists(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_window_aux(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_window_owners(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_control_state(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_continuations(&self) -> Result<HashSet<u32>, String> {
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
        Ok(control_buffers)
    }

    fn validate_creation_buffers(
        &self,
        domain: Option<&DeviceRestoreDomain>,
    ) -> Result<HashSet<u32>, String> {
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
        Ok(creation_buffers)
    }

    fn validate_execution_state(&self) -> Result<(), String> {
        self.timed_send.validate(&self.schedule)?;
        self.fibers.validate(&self.heap, &self.schedule)?;
        if self
            .nonvolatile_vfp
            .keys()
            .any(|&thread| !self.schedule.contains_thread(thread))
        {
            return Err("Invalid saved floating-point owner".into());
        }
        Ok(())
    }

    fn validate_com_storage(
        &self,
        control_buffers: &HashSet<u32>,
        creation_buffers: &HashSet<u32>,
    ) -> Result<(), String> {
        let com_storage = |p| {
            self.com_streams.objects.contains_key(&p)
                || self.com_streams.backings.values().any(|b| b.handle == p)
                || self.com_bindings.objects.contains_key(&p)
                || self.native_com.scopes.contains_key(&p)
                || self.native_com.scopes.values().any(|s| s.temporary == p)
        };
        let system_owner = |p| {
            self.window_aux.owns(p)
                || self.clipboard.client.owns(p)
                || control_buffers.contains(&p)
                || creation_buffers.contains(&p)
        };
        self.com_errors.validate(
            &self.heap,
            |t| self.schedule.contains_thread(t),
            |p| com_storage(p) || system_owner(p),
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
            |p| self.com_errors.owns(p) || system_owner(p),
        )?;
        let other_com_owner = |p| self.com_errors.owns(p) || com_storage(p) || system_owner(p);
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
        Ok(())
    }

    fn validate_console_state(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_module_ranges(&self) -> Result<(), String> {
        if self
            .image_metadata
            .slots
            .values()
            .any(|slot| self.free_module_bases.contains(slot))
        {
            return Err("saved module slot is both allocated and free".into());
        }
        self.image_metadata.validate(&self.modules)?;
        if self.ce_function_tables.len() > self.modules.len() + 1
            || self
                .ce_function_tables
                .iter()
                .any(|(&owner, &(table, size))| {
                    table & 3 != 0
                        || size == 0
                        || size & 7 != 0
                        || if owner == self.image_base {
                            !contains_table((self.image_base, self.image_size), table, size)
                        } else {
                            !self.modules.iter().any(|m| {
                                m.base == owner
                                    && !self.image_metadata.datafiles.contains(&owner)
                                    && m.resident_regions
                                        .iter()
                                        .any(|&range| contains_table(range, table, size))
                            })
                        }
                })
        {
            return Err("invalid CE exception function table range".into());
        }
        Ok(())
    }

    fn validate_runtime_state(&self) -> Result<(), String> {
        if let Some(identity) = &self.pocketpc_processor {
            identity.validate()?;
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
        Ok(())
    }

    fn validate_graphics_and_mappings(&self) -> Result<(), String> {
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
        Ok(())
    }
}

fn contains_table((base, size): (u32, u32), address: u32, length: u32) -> bool {
    address >= base && u64::from(address) + u64::from(length) <= u64::from(base) + u64::from(size)
}

#[cfg(test)]
mod tests {
    use super::contains_table;
    #[test]
    fn table_must_fit_entire_region() {
        assert!(contains_table((32, 16), 32, 16));
        assert!(!contains_table((32, 16), 28, 8));
        assert!(!contains_table((32, 16), 44, 8));
    }
    #[test]
    fn table_end_does_not_wrap_at_four_gib() {
        let last_page = (0xffff_f000, 4096);
        assert!(contains_table(last_page, 0xffff_fff8, 8));
        assert!(!contains_table(last_page, 0xffff_fff8, 16));
    }
}
