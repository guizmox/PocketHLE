use super::*;
impl<'image> Startup<'image> {
    pub(super) fn mobile_graphics(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            args,
            token,
            depth,
            ..
        } = *call;
        if let Some(binding) = kind
            .filter(|(ns, _)| crate::metadata::d3dm::is_namespace(ns))
            .and_then(|_| self.assembly.d3dm_member(token))
        {
            let normalized;
            let (binding, args) = if let (
                Member::DeviceHandle,
                [id, adapter, ty, vm::Value::Int(handle), flags, params],
            ) = (binding, args)
            {
                let index = usize::try_from(*handle)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                normalized = [
                    *id,
                    *adapter,
                    *ty,
                    vm::Value::Reference(index),
                    *flags,
                    *params,
                ];
                (Member::Device, normalized.as_slice())
            } else {
                (binding, args)
            };
            if let (Member::Device, [_, _, _, vm::Value::Reference(control), _, _]) =
                (binding, args)
            {
                if self.graphics.has_context() {
                    return Err(vm::Fault::UnsupportedD3dmState);
                }
                if !self.forms.contains_control(*control) {
                    return Err(vm::Fault::InvalidD3dmCall);
                }
            }
            if let (Member::Description | Member::DriverName, [address]) = (binding, args) {
                if machine.read_address(*address) != Some(vm::Value::AdapterDetails) {
                    return Err(vm::Fault::InvalidD3dmCall);
                }
                let name = if binding == Member::Description {
                    self.d3dm.renderer_info(&self.graphics).name.as_str()
                } else {
                    "pocket-d3dm"
                };
                let name = name.to_owned();
                return Ok(Handled(self.intern(name).map(Some)?));
            }
            if matches!(
                binding,
                Member::FontProperty(_) | Member::DrawText | Member::Measure | Member::Font
            ) {
                return self.mobile_font(machine, binding, args);
            }
            if binding == Member::FromStream {
                let [vm::Value::Reference(device), stream] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                let (_, _, data) = self
                    .resource_tail(machine, *stream)
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                return Ok(Handled(
                    self.d3dm.load_texture(machine, *device, data).map(Some)?,
                ));
            }
            let result = self
                .d3dm
                .call(machine, &self.assembly, binding, args, &self.graphics)?;
            if binding == Member::Reset {
                let [Value::Reference(id), _] = args else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                for handler in self.d3dm.reset_handlers() {
                    machine.invoke_event(self, *id, handler, Value::Null, depth + 1)?;
                }
            }
            return Ok(Handled(result));
        }

        Ok(Miss)
    }

    fn mobile_font(
        &mut self,
        machine: &mut vm::Machine,
        binding: Member,
        args: &[Value],
    ) -> Dispatch {
        if let Member::FontProperty(property) = binding {
            use crate::metadata::d3dm::FontProperty;
            use vm::Value::{FontDescription, HostString};
            let [address, value] = args else {
                return Err(vm::Fault::InvalidD3dmCall);
            };
            let Some(FontDescription(mut description)) = machine.read_address(*address) else {
                return Err(vm::Fault::InvalidD3dmCall);
            };
            if property == FontProperty::FaceName {
                let name = self
                    .resolve_string(*value)
                    .ok_or(vm::Fault::InvalidD3dmCall)?;
                if name.encode_utf16().count() >= 32 || name.contains('\0') {
                    return Err(vm::Fault::InvalidD3dmCall);
                }
                let HostString(index) = self.intern(name)? else {
                    return Err(vm::Fault::InvalidD3dmCall);
                };
                description.face = Some(index);
            } else {
                description.set(property, *value)?;
            }
            machine.write_address(*address, FontDescription(description))?;
            return Ok(Handled(None));
        }
        if matches!(binding, Member::DrawText | Member::Measure) {
            let [_, _, text, ..] = args else {
                return Err(vm::Fault::InvalidD3dmCall);
            };
            let string = self
                .resolve_string(*text)
                .ok_or(vm::Fault::InvalidD3dmCall)?;
            machine.charge(string.len())?;
            if binding == Member::Measure {
                return Ok(Handled(
                    self.d3dm.measure(machine, args, &string).map(Some)?,
                ));
            }
            return Ok(Handled(self.d3dm.draw_text(args, &string).map(Some)?));
        }
        let [vm::Value::Reference(id), vm::Value::Reference(device), font] = args else {
            return Err(vm::Fault::InvalidD3dmCall);
        };
        let source = match font {
            vm::Value::Reference(id) => self
                .forms
                .render_font(*id)
                .ok_or(vm::Fault::InvalidD3dmCall)?,
            vm::Value::FontDescription(desc) => {
                let face = match desc.face {
                    Some(i) => self
                        .strings
                        .get(i)
                        .ok_or(vm::Fault::InvalidD3dmCall)?
                        .as_ref(),
                    None => "",
                };
                desc.font(face)
            }
            _ => return Err(vm::Fault::InvalidD3dmCall),
        };
        self.d3dm.create_font(*id, *device, source)?;
        Ok(Handled(None))
    }
    pub(super) fn device_services(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        if let (Some(("Sensors", class)), Some(name)) = (kind, member) {
            let sample = match args {
                [address] => machine.read_address(*address),
                _ => None,
            };
            let sample_args = sample.map(|sample| [sample]);
            let args = sample_args
                .as_ref()
                .map_or(args, |values| values.as_slice());
            if let Some(value) = self.sensors.call(class, name, args) {
                return Ok(Handled(value));
            }
        }
        if let (Some(("OpenGLES", "egl")), Some(name)) = (kind, member) {
            if name == "CreateContext" && self.d3dm.has_device() {
                return Err(vm::Fault::UnsupportedD3dmState);
            }
            if let Some(result) = self.graphics.egl(machine, name, args) {
                return Ok(Handled(result?));
            }
        }
        if kind == Some(("OpenGLES", "Vector3f")) {
            use vm::Value::{Float, Vector3};
            let value = match (member, args) {
                (Some("op_Multiply"), [Vector3(vector), Float(scale)]) => Some(
                    vector.map(|bits| (f32::from_bits(bits) * f32::from_bits(*scale)).to_bits()),
                ),
                (Some("op_Addition" | "op_Subtraction"), [Vector3(left), Vector3(right)]) => {
                    Some(std::array::from_fn(|i| {
                        let (left, right) = (f32::from_bits(left[i]), f32::from_bits(right[i]));
                        if member == Some("op_Addition") {
                            left + right
                        } else {
                            left - right
                        }
                        .to_bits()
                    }))
                }
                _ => None,
            };
            if let Some(value) = value {
                return Ok(Handled(Some(Vector3(value))));
            }
        }
        if let (Some(("OpenGLES", "gl")), Some(name)) = (kind, member) {
            if let Some(result) = self.graphics.gl(machine, name, args) {
                return Ok(Handled(result));
            }
        }

        Ok(Miss)
    }
}
