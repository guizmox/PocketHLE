//! Small, signature-checked subset of mscorlib object services.
use super::Startup;
use crate::{
    d3dm::caps,
    metadata::framework::ObjectMember,
    vm::{Fault, Machine, Value},
};

fn append(out: &mut String, text: &str) -> Result<(), Fault> {
    if text.len() > 16 * 1024 * 1024 - out.len() {
        return Err(Fault::Budget);
    }
    out.try_reserve(text.len()).map_err(|_| Fault::Budget)?;
    out.push_str(text);
    Ok(())
}

// Only numbered substitutions without alignment or format specifiers.
fn positional(
    mut format: &str,
    args: &[Value],
    render: impl Fn(Value) -> Result<String, Fault>,
) -> Result<String, Fault> {
    let mut out = String::new();
    while let Some(i) = format.find(['{', '}']) {
        append(&mut out, &format[..i])?;
        let (key, tail) = format[i..]
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .ok_or(Fault::InvalidSignature)?;
        if !key.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Fault::InvalidSignature);
        }
        let index = key.parse::<usize>().map_err(|_| Fault::InvalidSignature)?;
        append(
            &mut out,
            &render(*args.get(index).ok_or(Fault::InvalidSignature)?)?,
        )?;
        format = tail;
    }
    append(&mut out, format)?;
    Ok(out)
}

impl Startup<'_> {
    fn object_text(&self, value: Value) -> Result<String, Fault> {
        Ok(match value {
            value @ (Value::DateTimeTicks(_) | Value::DateTime(_)) => {
                let seconds = crate::clock::unix_seconds(value).ok_or(Fault::TimeOverflow)?;
                format!(
                    "{} {:02}:{:02}:{:02}",
                    crate::system::date_text(seconds),
                    seconds / 3600 % 24,
                    seconds / 60 % 60,
                    seconds % 60
                )
            }
            Value::Null => String::new(),
            Value::Int(n) => n.to_string(),
            Value::Boolean(flag) => if flag { "True" } else { "False" }.into(),
            Value::DriverVersion => env!("CARGO_PKG_VERSION").into(),
            Value::DisplayFormat => "R5G6B5".into(),
            Value::Guid(bytes) => {
                let hex = format!("{:032x}", u128::from_be_bytes(bytes));
                format!(
                    "{}-{}-{}-{}-{}",
                    &hex[..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..]
                )
            }
            _ => self.resolve_string(value).ok_or(Fault::InvalidSignature)?,
        })
    }
    pub(super) fn concat_objects(&self, items: &[Value]) -> Result<String, Fault> {
        let mut out = String::new();
        for &value in items {
            append(&mut out, &self.object_text(value)?)?;
        }
        Ok(out)
    }
    pub(super) fn object_call(
        &mut self,
        machine: &mut Machine,
        member: ObjectMember,
        args: &[Value],
    ) -> Result<Value, Fault> {
        use ObjectMember::*;
        let invalid = Fault::InvalidSignature;
        let text = match (member, args) {
            (GetType, [owner]) => {
                return Ok(Value::CapsType(caps::Group::of(*owner).ok_or(invalid)?))
            }
            (Properties, [Value::CapsType(group)]) => return group.properties(machine),
            (Name, [Value::CapsProperty(id)]) => {
                caps::PROPERTIES.get(*id).ok_or(invalid)?.name.to_owned()
            }
            (Read, [Value::CapsProperty(id), owner, Value::Null]) => {
                return caps::PROPERTIES.get(*id).ok_or(invalid)?.read(*owner, || {
                    self.d3dm.renderer_info(&self.graphics).hardware_accelerated
                })
            }
            (EndsWith, [value, suffix]) => {
                let suffix = self
                    .resolve_string(*suffix)
                    .ok_or(Fault::InvalidSignature)?;
                return Ok(Value::Int(
                    self.resolve_string(*value)
                        .ok_or(invalid)?
                        .ends_with(&suffix) as i32,
                ));
            }
            (FormatPair, [pattern, values @ ..]) => positional(
                &self.resolve_string(*pattern).ok_or(invalid)?,
                values,
                |v| self.object_text(v),
            )?,
            (Format, [pattern, array]) => positional(
                &self.resolve_string(*pattern).ok_or(invalid)?,
                machine.array(*array).ok_or(Fault::Reference)?,
                |v| self.object_text(v),
            )?,
            (Concat, items) => self.concat_objects(items)?,
            (AppendText | AppendObject, [builder, value]) => {
                let text = match value {
                    Value::Null => String::new(),
                    _ if member == AppendText => self.resolve_string(*value).ok_or(invalid)?,
                    _ => self.object_text(*value)?,
                };
                machine.append_builder(*builder, &text)?;
                return Ok(*builder);
            }
            (BuilderText | ToString, [owner @ Value::Reference(_)]) => {
                machine.builder_text(*owner)?
            }
            (ToString, [address]) => {
                self.object_text(machine.read_address(*address).ok_or(invalid)?)?
            }
            _ => return Err(invalid),
        };
        self.intern(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positional_format_does_not_reinterpret_substitutions() {
        let args = [Value::Int(1)];
        assert_eq!(
            positional("{0}/{0}", &args, |_| Ok("{1}".into())).unwrap(),
            "{1}/{1}"
        );
        for bad in ["{0", "}", "{1}", "{0:X}", "{0,5}", "{+0}"] {
            assert_eq!(
                positional(bad, &args, |_| Ok(String::new())),
                Err(Fault::InvalidSignature)
            );
        }
    }
}
