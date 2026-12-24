use super::*;
impl<'image> Startup<'image> {
    pub(super) fn collection_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            depth,
            ..
        } = *call;
        match (kind, member, args) {
            (Some(("System.Collections", "Hashtable")), Some(".ctor"), [Value::Reference(id)]) => {
                self.tables.insert(*id, Default::default());
                return Ok(Handled(None));
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("ContainsKey"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                return Ok(Handled(Some(Value::Int(i32::from(
                    self.tables
                        .get(id)
                        .ok_or(vm::Fault::Reference)?
                        .contains(ty),
                )))));
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("Add"),
                [Value::Reference(id), Value::ManagedType(ty), Value::Null],
            ) => {
                if !self
                    .tables
                    .get_mut(id)
                    .ok_or(vm::Fault::Reference)?
                    .insert(*ty)
                {
                    return Err(vm::Fault::ManagedException);
                }
                return Ok(Handled(None));
            }
            (
                Some(("System.Collections", "Hashtable")),
                Some("Remove"),
                [Value::Reference(id), Value::ManagedType(ty)],
            ) => {
                self.tables
                    .get_mut(id)
                    .ok_or(vm::Fault::Reference)?
                    .remove(ty);
                return Ok(Handled(None));
            }
            (Some(("System", "Activator")), Some("CreateInstance"), [Value::ManagedType(ty)]) => {
                let ctor = self
                    .assembly
                    .constructor(*ty)
                    .ok_or(vm::Fault::InvalidSignature)?;
                return Ok(Handled(machine.construct(self, ctor, depth + 1).map(Some)?));
            }
            (
                Some(("System.Runtime.CompilerServices", "RuntimeHelpers")),
                Some("GetObjectValue"),
                [value],
            ) => return Ok(Handled(Some(*value))),
            _ => Ok(Miss),
        }
    }

    pub(super) fn thread_data(
        &mut self,
        _machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        match (kind, member, args) {
            (Some(("System.Threading", "Thread")), Some("GetNamedDataSlot"), [name]) => {
                let name = string(*name).ok_or(vm::Fault::Reference)?;
                let id = self
                    .data_slots
                    .iter()
                    .position(|(key, _)| key == &name)
                    .unwrap_or_else(|| {
                        self.data_slots.push((name, Value::Null));
                        self.data_slots.len() - 1
                    });
                return Ok(Handled(Some(Value::DataSlot(id))));
            }
            (Some(("System.Threading", "Thread")), Some("GetData"), [Value::DataSlot(id)]) => {
                return Ok(Handled(Some(
                    self.data_slots.get(*id).ok_or(vm::Fault::Reference)?.1,
                )));
            }
            (
                Some(("System.Threading", "Thread")),
                Some("SetData"),
                [Value::DataSlot(id), value],
            ) => {
                self.data_slots.get_mut(*id).ok_or(vm::Fault::Reference)?.1 = *value;
                return Ok(Handled(None));
            }
            _ => Ok(Miss),
        }
    }

    pub(super) fn stream_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        let text: Option<String> = match (kind, member, args) {
            (
                Some(("System.IO", "StreamReader")),
                Some(".ctor"),
                [Value::Reference(id), handle],
            ) if machine.stream(*handle).is_some() => {
                let (stream, position, bytes) = self
                    .resource_tail(machine, *handle)
                    .ok_or(vm::Fault::Reference)?;
                let start = if bytes.starts_with(b"\xef\xbb\xbf") {
                    3
                } else {
                    0
                };
                machine.open_resource_reader(*id, stream, position + start)?;
                return Ok(Handled(None));
            }
            (
                Some(("System.IO", "TextReader" | "StreamReader")),
                Some("ReadLine"),
                [Value::Reference(id)],
            ) => {
                let (stream, offset) = machine.resource_reader(*id).ok_or(vm::Fault::Reference)?;
                let bytes = self
                    .streams
                    .get(stream)
                    .and_then(|stream| *stream)
                    .and_then(|data| data.get(*offset..))
                    .ok_or(vm::Fault::Reference)?;
                if bytes.is_empty() {
                    return Ok(Handled(Some(Value::Null)));
                }
                let length = bytes
                    .iter()
                    .position(|&b| matches!(b, b'\r' | b'\n'))
                    .unwrap_or(bytes.len());
                let terminator = match bytes.get(length..) {
                    Some([b'\r', b'\n', ..]) => 2,
                    Some([_, ..]) => 1,
                    _ => 0,
                };
                *offset += length + terminator;
                Some(String::from_utf8_lossy(&bytes[..length]).into_owned())
            }
            (Some(("System.IO", "StreamReader")), Some(".ctor"), [Value::Reference(id), path]) => {
                let path = string(*path).ok_or(vm::Fault::InvalidSignature)?;
                self.storage.open_reader(*id, &path)?;
                return Ok(Handled(None));
            }
            (
                Some(("System.IO", "StreamWriter")),
                Some(".ctor"),
                [Value::Reference(id), path, Value::Int(0)],
            ) => {
                let path = string(*path).ok_or(vm::Fault::InvalidSignature)?;
                self.storage.open_writer(*id, &path)?;
                return Ok(Handled(None));
            }
            _ => None,
        };
        self.intern_result(text)
    }

    pub(super) fn serialization_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            depth,
            ..
        } = *call;
        match (kind, member, args) {
            (Some(("System", "Type")), Some("GetTypeFromHandle"), [Value::MetadataToken(ty)]) => {
                return Ok(Handled(Some(Value::ManagedType(*ty))));
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some(".ctor"),
                [Value::Reference(serializer), Value::ManagedType(ty)],
            ) => {
                self.storage.serializer(*serializer, *ty);
                return Ok(Handled(None));
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some("Serialize"),
                [Value::Reference(serializer), Value::Reference(writer), object],
            ) => {
                self.storage
                    .serialize(&self.assembly, machine, *serializer, *writer, *object)?;
                return Ok(Handled(None));
            }
            (
                Some(("System.Xml.Serialization", "XmlSerializer")),
                Some("Deserialize"),
                [Value::Reference(serializer), Value::Reference(reader)],
            ) => {
                let (constructor, fields) =
                    self.storage
                        .deserialize_plan(&self.assembly, *serializer, *reader)?;
                let object = machine.construct(self, constructor, depth + 1)?;
                let Value::Reference(id) = object else {
                    return Err(vm::Fault::Reference);
                };
                for (token, value) in fields {
                    machine.write_address(Value::FieldAddress(id, token), value)?;
                }
                return Ok(Handled(Some(object)));
            }
            (
                Some(("System.IO", "TextReader" | "TextWriter" | "StreamReader")),
                Some("Close"),
                [Value::Reference(id)],
            ) => {
                self.storage.close(*id);
                machine.close_resource_reader(*id);
                return Ok(Handled(None));
            }
            _ => {}
        }

        Ok(Miss)
    }

    pub(super) fn assembly_resources(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        if let (Some(("OpenGLES", "Texture")), Some(property), [vm::Value::Int(name)]) =
            (kind, member, args)
        {
            let value = match property {
                "get_Name" => Some(*name),
                "get_Width" => self
                    .graphics
                    .texture_size(*name as u32)
                    .map(|(w, _)| w as i32),
                "get_Height" => self
                    .graphics
                    .texture_size(*name as u32)
                    .map(|(_, h)| h as i32),
                _ => None,
            };
            if let Some(value) = value {
                return Ok(Handled(Some(vm::Value::Int(value))));
            }
        }
        match (kind, member, args) {
            (Some(("System", "Object")), Some(".ctor"), [Value::Reference(_)]) => {
                return Ok(Handled(None));
            }
            (Some(("System.Reflection", "Assembly")), Some("GetExecutingAssembly"), []) => {
                return Ok(Handled(Some(vm::Value::Assembly)));
            }
            (
                Some(("System.Reflection", "Assembly")),
                Some("GetManifestResourceStream"),
                [vm::Value::Assembly, name],
            ) => {
                if let Some(data) = string(*name).and_then(|name| self.assembly.resource(&name)) {
                    let id = if let Some(id) = self.streams.iter().position(Option::is_none) {
                        self.streams[id] = Some(data);
                        id
                    } else {
                        self.streams.try_reserve(1).map_err(|_| vm::Fault::Budget)?;
                        self.streams.push(Some(data));
                        self.streams.len() - 1
                    };
                    return Ok(Handled(machine.open_stream(id).map(Some)?));
                }
                return Ok(Handled(Some(vm::Value::Null)));
            }
            (
                Some(("OpenGLES", "Texture")),
                Some("LoadStream"),
                [handle, vm::Value::Int(filter)],
            ) => {
                if let Some(texture) = self
                    .resource_tail(machine, *handle)
                    .and_then(|(_, _, data)| self.graphics.texture(data, *filter != 0))
                {
                    return Ok(Handled(Some(vm::Value::Int(texture as i32))));
                }
            }
            _ => {}
        }
        if kind == Some(("System", "IDisposable")) && member == Some("Dispose") {
            if let [vm::Value::Reference(id)] = args {
                if self.files.close(*id) {
                    return Ok(Handled(None));
                }
            }
            if let Some(value) = self.sensors.call("IDisposable", "Dispose", args) {
                return Ok(Handled(value));
            }
        }

        Ok(Miss)
    }
}
