//! Bind the managed HTC sensor SDK at its public interface. The wrappers
//! may be linked into the guest rather than referenced as an assembly.
use super::{compressed, read_index, string_at, Assembly};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Accelerometer,
    Sample,
    Navigation,
    Subscribe,
    Unsubscribe,
    Dispose,
    Handler,
    Vector,
    Axis(usize),
}

impl Assembly<'_> {
    fn sensor_methods(&self, index: usize) -> Option<std::ops::Range<u32>> {
        let start = self.type_method_list(index)?;
        let end = self.type_method_list(index + 1)?;
        if start == 0 || end > self.rows[6] + 1 || end < start || end - start > 256 {
            return None;
        }
        Some((0x06000000 | start as u32)..(0x06000000 | end as u32))
    }

    fn sensor_import(&self, index: usize, module: &str, entry: &str) -> bool {
        self.sensor_methods(index)
            .into_iter()
            .flatten()
            .any(|token| {
                self.method_row(token)
                    .and_then(|row| super::word(row, 6))
                    .is_some_and(|flags| flags & 0x2000 != 0)
                    && self.pinvoke(token).is_some_and(|(dll, name)| {
                        name == entry && dll.trim_end_matches(".dll").eq_ignore_ascii_case(module)
                    })
            })
    }

    pub(crate) fn rotation_callback(&self, token: u32, instance: bool) -> bool {
        let flags = if instance { 0x20 } else { 0 };
        self.method_signature_blob(token) == Some(&[flags, 2, 1, 13, 13])
            && self.method(token).is_some()
    }

    pub(crate) fn sensor_bindings(&self) -> BTreeMap<u32, Method> {
        use Method::*;
        let mut bindings = BTreeMap::new();
        if self.rows[28] == 0 {
            return bindings;
        }
        let mut types = BTreeMap::new();
        for index in 0..self.rows[2] {
            if let Some((
                "Sensors",
                name @ ("HTCSensorBase"
                | "HTCGSensor"
                | "HTCNavSensor"
                | "GVector"
                | "NavSensorMoveHandler"),
            )) = self.local_type_name(index)
            {
                if types.insert(name, index).is_some() {
                    return bindings;
                }
            }
        }
        let gravity = types.contains_key("HTCGSensor")
            && types.contains_key("GVector")
            && types
                .get("HTCSensorBase")
                .is_some_and(|&i| self.sensor_import(i, "HTCSensorSDK", "HTCSensorOpen"));
        let navigation = types.contains_key("NavSensorMoveHandler")
            && types
                .get("HTCNavSensor")
                .is_some_and(|&i| self.sensor_import(i, "HTCAPI", "HTCNavOpen"));
        let local = |bytes: &[u8], name: &str| {
            compressed(bytes).is_some_and(|(ty, tail)| {
                tail.is_empty() && ty & 3 == 0 && types.get(name).is_some_and(|i| ty >> 2 == i + 1)
            })
        };
        for (&owner, &index) in &types {
            let Some(methods) = self.sensor_methods(index) else {
                continue;
            };
            for token in methods {
                let Some(row) = self.method_row(token) else {
                    continue;
                };
                let Some(name) =
                    read_index(row, 8, self.string_size).and_then(|i| string_at(self.strings, i))
                else {
                    continue;
                };
                let Some(sig) = self.method_signature_blob(token) else {
                    continue;
                };
                let binding = match (owner, name, sig) {
                    ("HTCGSensor", ".ctor", [0x20, 0, 1]) if gravity => Accelerometer,
                    ("HTCGSensor", "GetGVector", [0x20, 0, 17, ty @ ..])
                        if gravity && local(ty, "GVector") =>
                    {
                        Sample
                    }
                    ("GVector", ".ctor", [0x20, 3, 1, 13, 13, 13]) if gravity => Vector,
                    ("GVector", "get_X", [0x20, 0, 13]) if gravity => Axis(0),
                    ("GVector", "get_Y", [0x20, 0, 13]) if gravity => Axis(1),
                    ("GVector", "get_Z", [0x20, 0, 13]) if gravity => Axis(2),
                    ("HTCNavSensor", ".ctor", [0x20, 1, 1, 18, ty @ ..])
                        if navigation
                            && compressed(ty).is_some_and(|(code, tail)| {
                                tail.is_empty()
                                    && code & 3 == 1
                                    && self.external(code >> 2)
                                        == Some(("System.Windows.Forms", "Form"))
                            }) =>
                    {
                        Navigation
                    }
                    ("NavSensorMoveHandler", ".ctor", [0x20, 2, 1, 28, 24]) if navigation => {
                        Handler
                    }
                    (
                        "HTCNavSensor",
                        "add_Rotated" | "remove_Rotated",
                        [0x20, 1, 1, 18, ty @ ..],
                    ) if navigation && local(ty, "NavSensorMoveHandler") => {
                        if name == "add_Rotated" {
                            Subscribe
                        } else {
                            Unsubscribe
                        }
                    }
                    ("HTCNavSensor", "Dispose", [0x20, 0, 1]) if navigation => Dispose,
                    ("HTCGSensor", "Dispose", [0x20, 0, 1]) if gravity => Dispose,
                    _ => continue,
                };
                bindings.insert(token, binding);
            }
        }
        bindings
    }
}
