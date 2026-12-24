use super::*;
impl<'image> Startup<'image> {
    pub(super) fn primitive_text(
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
        let string = |value| self.resolve_string(value);
        let text: Option<String> = match (kind, member, args) {
            (Some(("System", _)), Some(".ctor"), [object, message])
                if self.assembly.exception_constructor(token) =>
            {
                machine.initialize_exception(*object, token, *message)?;
                return Ok(Handled(None));
            }
            (Some(("System", "Exception")), Some("get_Message"), [object])
                if self.assembly.exception_message(token) =>
            {
                return Ok(Handled(machine.exception_message(*object).map(Some)?));
            }
            (Some(("System.Windows.Forms", "MessageBox")), Some("Show"), [value])
                if self.assembly.message_box_show(token).is_some() =>
            {
                let message = string(*value).ok_or(vm::Fault::InvalidSignature)?;
                if message.len() > 4096 {
                    return Err(vm::Fault::Budget);
                }
                let show = self.dialog.ok_or(vm::Fault::UnsupportedCall(token))?;
                if !show(&message) {
                    return Err(vm::Fault::HostStopped);
                }
                return Ok(Handled(Some(Value::Int(1)))); // DialogResult.OK
            }
            (Some(("System", "Int32" | "Boolean")), Some("ToString"), [address])
                if self.assembly.primitive_to_string(token) =>
            {
                let Some(Value::Int(n)) = machine.read_address(*address) else {
                    return Err(vm::Fault::InvalidSignature);
                };
                Some(match kind {
                    Some((_, "Boolean")) => if n == 0 { "False" } else { "True" }.to_owned(),
                    _ => n.to_string(),
                })
            }
            (Some(("System", "String")), Some("Concat"), [array])
                if self.assembly.object_concat(token) =>
            {
                let items = machine.array(*array).ok_or(vm::Fault::Reference)?;
                Some(self.concat_objects(items)?)
            }
            (Some(("System.Text", "Encoding")), Some("get_Default"), []) => {
                return Ok(Handled(Some(Value::DefaultEncoding)))
            }
            (
                Some(("System.Text", "Encoding")),
                Some("GetBytes"),
                [Value::DefaultEncoding, text],
            ) => {
                let text = string(*text).ok_or(vm::Fault::Reference)?;
                return Ok(Handled(machine.byte_array(text.as_bytes()).map(Some)?));
            }
            _ => None,
        };
        self.intern_result(text)
    }

    pub(super) fn visual_basic(
        &mut self,
        _machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        let text: Option<String> = match (kind, member, args) {
            (
                Some(("System.Windows.Forms", "MouseEventArgs")),
                Some("get_X" | "get_Y"),
                [Value::MouseEvent(x, y)],
            ) => {
                return Ok(Handled(Some(Value::Int(if member == Some("get_X") {
                    *x
                } else {
                    *y
                }))));
            }
            (Some(("System.Windows.Forms", "Application")), Some("Exit"), []) => {
                self.forms.request_close();
                return Ok(Handled(None));
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Hex"), [Value::Float(bits)]) => {
                Some(format!(
                    "{:X}",
                    f32::from_bits(*bits).round_ties_even() as i32
                ))
            }
            (
                Some(("Microsoft.VisualBasic.CompilerServices", "Conversions")),
                Some("ToString"),
                [value],
            ) => match value {
                Value::Int(n) => Some(n.to_string()),
                Value::Float(n) => Some(f32::from_bits(*n).to_string()),
                Value::Double(n) => Some(f64::from_bits(*n).to_string()),
                Value::DateTime(_) | Value::DateTimeTicks(_) => {
                    crate::clock::unix_seconds(*value).map(system::date_text)
                }
                _ => None,
            },
            (Some(("Microsoft.VisualBasic", "DateAndTime")), Some("get_Now"), []) => {
                let seconds = self
                    .clock
                    .now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                return Ok(Handled(Some(Value::DateTime(seconds))));
            }
            (
                Some(("Microsoft.VisualBasic", "Strings")),
                Some("Format"),
                [date @ (Value::DateTime(_) | Value::DateTimeTicks(_)), pattern],
            ) if string(*pattern).as_deref() == Some("HH:mm:ss") => {
                crate::clock::unix_seconds(*date).map(|seconds| {
                    format!(
                        "{:02}:{:02}:{:02}",
                        seconds / 3600 % 24,
                        seconds / 60 % 60,
                        seconds % 60
                    )
                })
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Int"), [Value::Double(bits)]) => {
                return Ok(Handled(Some(Value::Double(
                    f64::from_bits(*bits).floor().to_bits(),
                ))))
            }
            (Some(("Microsoft.VisualBasic", "Conversion")), Some("Int"), [Value::Float(bits)]) => {
                return Ok(Handled(Some(Value::Float(
                    f32::from_bits(*bits).floor().to_bits(),
                ))))
            }
            _ => None,
        };
        self.intern_result(text)
    }

    pub(super) fn culture_call(
        &mut self,
        machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        let text: Option<String> = match (kind, member, args) {
            (Some(("System.Globalization", "CultureInfo")), Some("get_CurrentCulture"), []) => {
                return Ok(Handled(Some(Value::Culture)));
            }
            (
                Some(("System.Globalization", "CultureInfo")),
                Some("CreateSpecificCulture"),
                [name],
            ) if string(*name)
                .is_some_and(|name| name.is_empty() || name.eq_ignore_ascii_case("en-US")) =>
            {
                return Ok(Handled(Some(Value::Culture)));
            }
            (Some(("System", "Single")), Some("Parse"), [text, Value::Culture]) => {
                let value: f32 = string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .trim()
                    .parse()
                    .map_err(|_| vm::Fault::ManagedException)?;
                return Ok(Handled(Some(Value::Float(value.to_bits()))));
            }
            (Some(("System", "Int32")), Some("Parse"), [text]) => {
                let value = string(*text)
                    .ok_or(vm::Fault::Reference)?
                    .trim()
                    .parse()
                    .map_err(|_| vm::Fault::ManagedException)?;
                return Ok(Handled(Some(Value::Int(value))));
            }
            (Some(("System", "String")), Some("get_Length"), [value]) => {
                let text = string(*value).ok_or(vm::Fault::Reference)?;
                return Ok(Handled(Some(
                    Value::Int(text.encode_utf16().count() as i32),
                )));
            }
            (Some(("System", "String")), Some("StartsWith"), [value, prefix]) => {
                let value = string(*value).ok_or(vm::Fault::Reference)?;
                let prefix = string(*prefix).ok_or(vm::Fault::Reference)?;
                return Ok(Handled(Some(Value::Int(i32::from(
                    value.starts_with(&prefix),
                )))));
            }
            (
                Some(("System", "String")),
                Some("IndexOf"),
                [value, Value::Int(unit), start @ ..],
            ) if matches!(start, [] | [Value::Int(_)]) => {
                let value = string(*value).ok_or(vm::Fault::Reference)?;
                let start = match start {
                    [Value::Int(start)] => {
                        usize::try_from(*start).map_err(|_| vm::Fault::ManagedException)?
                    }
                    _ => 0,
                };
                let mut units = value.encode_utf16().enumerate();
                for _ in 0..start {
                    units.next().ok_or(vm::Fault::ManagedException)?;
                }
                let index = units
                    .find(|&(_, c)| c == *unit as u16)
                    .map_or(-1, |(index, _)| index as i32);
                return Ok(Handled(Some(Value::Int(index))));
            }
            (
                Some(("System", "String")),
                Some("Substring"),
                [value, Value::Int(start), Value::Int(length)],
            ) => {
                let text = string(*value).ok_or(vm::Fault::Reference)?;
                let start = usize::try_from(*start).map_err(|_| vm::Fault::ManagedException)?;
                let length = usize::try_from(*length).map_err(|_| vm::Fault::ManagedException)?;
                let units: Vec<_> = text.encode_utf16().collect();
                let end = start
                    .checked_add(length)
                    .ok_or(vm::Fault::ManagedException)?;
                Some(
                    String::from_utf16(units.get(start..end).ok_or(vm::Fault::ManagedException)?)
                        .map_err(|_| vm::Fault::ManagedException)?,
                )
            }
            (Some(("System", "String")), Some("Format"), [Value::Culture, format, array]) => {
                let format = string(*format).ok_or(vm::Fault::Reference)?;
                let items = machine.array(*array).ok_or(vm::Fault::Reference)?;
                if let [Value::Int(value)] = items {
                    Some(format.replace("{0}", &value.to_string()))
                } else {
                    return Err(vm::Fault::InvalidSignature);
                }
            }
            _ => None,
        };
        self.intern_result(text)
    }

    pub(super) fn paths_and_strings(
        &mut self,
        _machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind, member, args, ..
        } = *call;
        let string = |value| self.resolve_string(value);
        let text: Option<String> = match (kind, member, args) {
            (Some(("System.Reflection", "Assembly")), Some("GetName"), [Value::Assembly]) => {
                return Ok(Handled(Some(Value::AssemblyName)));
            }
            (
                Some(("System.Reflection", "AssemblyName")),
                Some("get_CodeBase"),
                [Value::AssemblyName],
            ) => Some(self.program_path.clone()),
            (Some(("System.IO", "Path")), Some("GetDirectoryName"), [path]) => string(*path)
                .and_then(|path| path.rsplit_once(['\\', '/']).map(|(dir, _)| dir.to_owned())),
            (Some(("System", "String")), Some("Concat"), [first, second, third]) => Some(
                [first, second, third]
                    .into_iter()
                    .map(|value| string(*value))
                    .collect::<Option<Vec<_>>>()
                    .ok_or(vm::Fault::InvalidSignature)?
                    .concat(),
            ),
            (Some(("System", "String")), Some("Concat"), [left, right]) => string(*left)
                .zip(string(*right))
                .map(|(left, right)| left + &right),
            _ => None,
        };
        self.intern_result(text)
    }

    pub(super) fn math_call(
        &mut self,
        _machine: &mut vm::Machine,
        call: &Call<'_, 'image>,
    ) -> Dispatch {
        let Call {
            kind,
            member,
            args,
            token,
            ..
        } = *call;
        if kind == Some(("System", "Math")) {
            use vm::numeric::float;
            let result = match (member, args) {
                (Some("Pow"), [Value::Double(x), Value::Double(y)])
                    if self.assembly.is_double_power(token) =>
                {
                    Some(f64::from_bits(*x).powf(f64::from_bits(*y)))
                }
                (Some("Atan"), [v]) => float(*v).map(f64::atan),
                (Some("Atan2"), [y, x]) => float(*y).zip(float(*x)).map(|(y, x)| y.atan2(x)),
                (Some("Abs"), [value]) => float(*value).map(f64::abs),
                (Some("Sin"), [value]) => float(*value).map(f64::sin),
                (Some("Cos"), [value]) => float(*value).map(f64::cos),
                (Some("Tan"), [value]) => float(*value).map(f64::tan),
                (Some("Sqrt"), [value]) => float(*value).map(f64::sqrt),
                (Some("Round"), [value]) => float(*value).map(f64::round_ties_even),
                _ => None,
            };
            if let Some(value) = result {
                let single = member == Some("Abs") && matches!(args, [vm::Value::Float(_)]);
                return Ok(Handled(Some(if single {
                    vm::Value::Float((value as f32).to_bits())
                } else {
                    vm::Value::Double(value.to_bits())
                })));
            }
        }
        if let (Some(("System", "IntPtr")), Some("op_Explicit"), [pointer]) = (kind, member, args) {
            if matches!(pointer, vm::Value::ArrayAddress(..) | vm::Value::Int(_)) {
                return Ok(Handled(Some(*pointer)));
            }
        }

        Ok(Miss)
    }
}
