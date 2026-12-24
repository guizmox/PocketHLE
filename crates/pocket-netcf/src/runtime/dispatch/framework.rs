use super::*;
impl<'image> Startup<'image> {
    pub(super) fn framework_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            token,
            depth,
        } = *call;
        match (member, args) {
            (Some("Sleep"), [vm::Value::Int(ms)]) if self.assembly.thread_sleep(token) => {
                machine.sleep(*ms)?;
                return Ok(Handled(None));
            }
            (Some("IsNaN"), [vm::Value::Float(bits)]) if self.assembly.single_is_nan(token) => {
                return Ok(Handled(Some(vm::Value::Int(i32::from(
                    f32::from_bits(*bits).is_nan(),
                )))))
            }
            (Some("Max"), [vm::Value::Float(a), vm::Value::Float(b)])
                if self.assembly.single_max(token) =>
            {
                let x = f32::from_bits(*a);
                return Ok(Handled(Some(vm::Value::Float(
                    if x.is_nan() || x > f32::from_bits(*b) {
                        *a
                    } else {
                        *b
                    },
                ))));
            }
            _ => {}
        }
        if kind.is_none() {
            if let Some(operation) = self.assembly.double_array_member(token) {
                return Ok(Handled(machine.double_array(operation, args)?));
            }
        }
        if matches!(kind, Some(("System", "TimeSpan" | "DateTime"))) {
            if let Some(binding) = self.assembly.clock_member(token) {
                return Ok(Handled(self.clock.call(machine, binding, args).map(Some)?));
            }
        }
        if matches!(
            kind,
            Some(("System.Collections", "ArrayList" | "IEnumerator"))
        ) {
            match self.assembly.collection_member(token) {
                Some(("ArrayList", "Sort")) => {
                    let [vm::Value::Reference(list), comparer] = args else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    let method = machine
                        .constructor(*comparer)
                        .and_then(|owner| self.assembly.comparer_method(owner))
                        .ok_or(vm::Fault::InvalidSignature)?;
                    machine.sort_list(self, depth, *list, *comparer, method)?;
                    return Ok(Handled(None));
                }
                Some(("ArrayList", name)) => return Ok(Handled(machine.array_list(name, args)?)),
                Some(("IEnumerator", name)) => {
                    if let Some(result) = machine.list_enumerator(name, args) {
                        return Ok(Handled(result?));
                    }
                }
                _ => {}
            }
        }

        Ok(Miss)
    }

    pub(super) fn binary_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, args, token, ..
        } = *call;
        if matches!(
            kind,
            Some(
                (
                    "System.IO",
                    "Stream" | "BinaryReader" | "MemoryStream" | "File"
                ) | ("System", "BitConverter")
                    | ("System.Text", "Encoding")
            )
        ) {
            if let Some(binding) = self.assembly.binary_member(token) {
                if binding == crate::metadata::binary::Member::Write {
                    let [vm::Value::Reference(stream), array, vm::Value::Int(offset), vm::Value::Int(count)] =
                        args
                    else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    self.d3dm
                        .write_stream(machine, *stream, *array, *offset, *count)?;
                    return Ok(Handled(None));
                }
                if binding == crate::metadata::binary::Member::GetString {
                    let [vm::Value::UnicodeEncoding, array, vm::Value::Int(offset), vm::Value::Int(count)] =
                        args
                    else {
                        return Err(vm::Fault::InvalidSignature);
                    };
                    return Ok(Handled(
                        self.intern(crate::binary::decode_unicode(
                            machine, *array, *offset, *count,
                        )?)
                        .map(Some)?,
                    ));
                }
                return Ok(Handled(self.file_call(machine, binding, args)?));
            }
        }

        Ok(Miss)
    }

    pub(super) fn application_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            token,
            ..
        } = *call;
        if let (Some(("System.Drawing", "Color")), Some("get_A"), [addr]) = (kind, member, args) {
            if let Some(vm::Value::Int(argb)) = machine.read_address(*addr) {
                return Ok(Handled(Some(vm::Value::Int((argb as u32 >> 24) as i32))));
            }
        }
        if let (Some(("System.Drawing", "Color")), Some("ToArgb"), [addr]) = (kind, member, args) {
            if let Some(color @ vm::Value::Int(_)) = machine.read_address(*addr) {
                return Ok(Handled(Some(color)));
            }
        }
        if let (Some(("System.Windows.Forms", "Application")), Some("DoEvents"), []) =
            (kind, member, args)
        {
            if self.forms.running() && self.assembly.is_event_pump(token) {
                return Err(vm::Fault::Yield);
            }
        }
        if let (
            Some(("System.Windows.Forms", "KeyEventArgs")),
            Some("get_KeyCode"),
            [vm::Value::KeyCode(key)],
        ) = (kind, member, args)
        {
            return Ok(Handled(Some(vm::Value::Int(*key))));
        }
        if let (
            Some(("System.Windows.Forms", "KeyPressEventArgs")),
            Some("get_KeyChar"),
            [vm::Value::KeyChar(ch)],
        ) = (kind, member, args)
        {
            return Ok(Handled(Some(vm::Value::Int(i32::from(*ch)))));
        }
        if kind == Some(("System", "Environment"))
            && member == Some("get_TickCount")
            && args.is_empty()
        {
            return Ok(Handled(Some(vm::Value::Int(
                self.clock.tick_count(self.started),
            ))));
        }

        Ok(Miss)
    }

    pub(super) fn object_services(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            token,
            depth,
        } = *call;
        if let (Some(("System.Collections.Generic", "List`1")), Some(name)) = (kind, member) {
            if let ("Remove", [list, value]) = (name, args) {
                let removed = machine.list_remove(
                    *list,
                    *value,
                    |field| self.assembly.field_default(field),
                    |s| self.resolve_string(s),
                )?;
                return Ok(Handled(Some(Value::Int(i32::from(removed)))));
            }
            if let Some(result) = machine.list(name, args) {
                return Ok(Handled(result?));
            }
        }
        if let (Some((_, "Enumerator") | ("System", "IDisposable")), Some(name)) = (kind, member) {
            if let Some(result) = machine.list_enumerator(name, args) {
                return Ok(Handled(result?));
            }
        }
        if let (
            Some(("System.Windows.Forms", "Control" | "Form")),
            Some(name @ ("OnPaint" | "OnClosing" | "OnKeyPress")),
            [Value::Reference(id), args],
        ) = (kind, member, args)
        {
            let event = name.strip_prefix("On").ok_or(vm::Fault::InvalidSignature)?;
            let handlers = self
                .forms
                .event_handlers(*id, event)
                .ok_or(vm::Fault::Reference)?;
            for handler in handlers {
                machine.invoke_event(self, *id, handler, *args, depth + 1)?;
            }
            return Ok(Handled(None));
        }
        if let Some((target, _)) = self.assembly.method_spec(token) {
            if self.assembly.member_type(target)
                == Some(("Microsoft.VisualBasic.CompilerServices", "Conversions"))
                && self.assembly.member_name(target) == Some("ToGenericParameter")
            {
                if let [value @ (Value::Null | Value::Reference(_))] = args {
                    return Ok(Handled(Some(*value)));
                }
            }
        }
        if matches!(
            kind,
            Some(
                ("System", "Type" | "Object" | "String")
                    | ("System.Reflection", _)
                    | ("System.Text", "StringBuilder")
            )
        ) {
            if let (Some(".ctor"), [owner]) = (member, args) {
                if self.assembly.string_builder_constructor(token) {
                    machine.new_builder(*owner)?;
                    return Ok(Handled(None));
                }
            }
            if let Some(binding) = self.assembly.object_member(token) {
                return Ok(Handled(self.object_call(machine, binding, args).map(Some)?));
            }
        }
        if let (
            Some((
                "System.Windows.Forms",
                class @ ("TreeNode" | "TreeNodeCollection" | "TreeViewEventArgs" | "TreeView"),
            )),
            Some(name),
        ) = (kind, member)
        {
            if class != "TreeView" || name == "get_Nodes" {
                let text = args.last().and_then(|v| self.resolve_string(*v));
                return Ok(Handled(
                    self.forms.tree_call(machine, class, name, args, text)?,
                ));
            }
        }

        Ok(Miss)
    }

    pub(super) fn debug_and_windows(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            token,
            ..
        } = *call;
        if let (Some(("System.Diagnostics", "Debug")), Some("WriteLine"), [value]) =
            (kind, member, args)
        {
            if self.assembly.debug_write_line(token) {
                let message = self
                    .resolve_string(*value)
                    .ok_or(vm::Fault::InvalidSignature)?;
                if std::env::var_os("POCKETHLE_NETCF_TRACE").is_some() {
                    eprintln!("Guest debug {message:?}");
                }
                return Ok(Handled(None));
            }
        }
        if let (Some(("System.Windows.Forms", "Application")), Some("Run"), [form])
        | (Some(("System.Windows.Forms", "Control")), Some("Show"), [form]) =
            (kind, member, args)
        {
            let owner = machine.constructor(*form).ok_or(vm::Fault::Reference)?;
            let paint = self.assembly.override_method(owner, "OnPaint", 1);
            self.forms.run(*form, paint).ok_or(vm::Fault::Reference)?;
            return Ok(Handled(None));
        }

        Ok(Miss)
    }

    pub(super) fn initialization_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        if kind == Some(("System.Runtime.CompilerServices", "RuntimeHelpers"))
            && member == Some("InitializeArray")
        {
            if let [array, vm::Value::MetadataToken(field)] = args {
                if let Some(bytes) = machine.bytes_mut(*array) {
                    let data = self
                        .assembly
                        .field_data(*field, bytes.len())
                        .ok_or(vm::Fault::Reference)?;
                    bytes.copy_from_slice(data);
                    return Ok(Handled(None));
                }
                if let Some(elements) = machine.array_mut(*array) {
                    let length = elements.len().checked_mul(4).ok_or(vm::Fault::Budget)?;
                    if let Some(data) = self.assembly.field_data(*field, length) {
                        for (element, bytes) in elements.iter_mut().zip(data.chunks_exact(4)) {
                            let word = u32::from_le_bytes(bytes.try_into().unwrap());
                            *element = if matches!(element, Value::Float(_)) {
                                Value::Float(word)
                            } else {
                                Value::Int(word as i32)
                            };
                        }
                        return Ok(Handled(None));
                    }
                }
            }
        }
        if let (Some(("Microsoft.VisualBasic", "VBMath")), Some(name)) = (kind, member) {
            if let Some(result) = self.system.vb_random(name, args) {
                return Ok(Handled(result));
            }
        }
        if let (Some(("System", "Random")), Some(name)) = (kind, member) {
            if let Some(result) = self.system.random(name, args) {
                return Ok(Handled(result?));
            }
        }

        Ok(Miss)
    }
}
