//! Managed HTC sensor objects use the session's accelerometer and navigation input.
use crate::{
    forms::Forms,
    metadata::{htc::Method, Assembly},
    sensors::Sensors,
    vm::{Fault, Machine, Value},
};
use std::collections::BTreeMap;

enum Device {
    Gravity,
    Ring { form: usize, handlers: Vec<Value> },
}

#[derive(Default)]
pub(crate) struct Services {
    methods: BTreeMap<u32, Method>,
    devices: BTreeMap<usize, Device>,
    last_wheel: Option<std::time::Duration>,
}

impl Services {
    pub fn new(assembly: &Assembly<'_>) -> Self {
        Self {
            methods: assembly.sensor_bindings(),
            ..Default::default()
        }
    }
    pub fn method(&self, token: u32) -> Option<Method> {
        self.methods.get(&token).copied()
    }
    pub fn active(&self) -> bool {
        !self.devices.is_empty()
    }
    pub fn trace(&self, id: usize, roots: &mut Vec<Value>) {
        if let Some(Device::Ring { form, handlers }) = self.devices.get(&id) {
            roots.push(Value::Reference(*form));
            roots.extend(handlers.iter().copied());
        }
    }
    pub fn sweep(&mut self, live: &[bool]) {
        self.devices.retain(|&id, _| live[id]);
        if self.devices.is_empty() {
            self.last_wheel = None;
        }
    }
    pub fn wheel(
        &mut self,
        owner: usize,
        delta: i16,
        now: std::time::Duration,
    ) -> Option<(Vec<Value>, [Value; 2])> {
        if delta == 0 {
            return None;
        }
        let handlers = self.handlers(owner);
        if handlers.is_empty() {
            return None;
        }
        // Map a 120-unit wheel detent to 1/16 turn. The SDK delegate
        // receives turns per second followed by the change in turns.
        let turns = f64::from(delta) / (120. * 16.);
        let rate = self
            .last_wheel
            .replace(now)
            .and_then(|last| now.checked_sub(last))
            .filter(|dt| !dt.is_zero() && dt.as_millis() <= 1500)
            .map_or(0., |dt| turns / dt.as_secs_f64());
        Some((handlers, [rate, turns].map(|n| Value::Double(n.to_bits()))))
    }
    fn handlers(&self, owner: usize) -> Vec<Value> {
        self.devices
            .values()
            .filter_map(|device| match device {
                Device::Ring { form, handlers } if *form == owner => Some(handlers.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect()
    }
    pub fn call(
        &mut self,
        method: Method,
        args: &[Value],
        machine: &mut Machine,
        forms: &Forms,
        sensors: &Sensors,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Delegate, Reference as Ref};
        let invalid = Fault::InvalidSignature;
        match (method, args) {
            (Method::Accelerometer, [Ref(id)]) => self.open(*id, Device::Gravity)?,
            (Method::Navigation, [Ref(id), Ref(form)]) if forms.contains_control(*form) => self
                .open(
                    *id,
                    Device::Ring {
                        form: *form,
                        handlers: Vec::new(),
                    },
                )?,
            (Method::Sample, [Ref(id)])
                if matches!(self.devices.get(id), Some(Device::Gravity)) =>
            {
                return Ok(Some(sensors.sample()));
            }
            (Method::Axis(index), [address]) => {
                let sample = machine.read_address(*address).unwrap_or(*address);
                return Sensors::component(sample, index).map(Some).ok_or(invalid);
            }
            (Method::Subscribe | Method::Unsubscribe, [Ref(id), handler @ Delegate { .. }]) => {
                let Some(Device::Ring { handlers, .. }) = self.devices.get_mut(id) else {
                    return Err(Fault::Reference);
                };
                if method == Method::Subscribe {
                    if handlers.len() >= 64 {
                        return Err(Fault::Budget);
                    }
                    handlers.try_reserve(1).map_err(|_| Fault::Budget)?;
                    handlers.push(*handler);
                } else if let Some(i) = handlers.iter().rposition(|v| v == handler) {
                    handlers.remove(i);
                }
            }
            (Method::Dispose, [Ref(id)]) => {
                self.devices.remove(id);
            }
            _ => return Err(invalid),
        }
        Ok(None)
    }
    fn open(&mut self, id: usize, device: Device) -> Result<(), Fault> {
        if self.devices.len() >= 64 {
            return Err(Fault::Budget);
        }
        if self.devices.contains_key(&id) {
            return Err(Fault::InvalidSignature);
        }
        self.devices.insert(id, device);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn ring_subscriptions_follow_form_lifetime_and_input_time() {
        let mut services = Services::default();
        let handler = Value::Delegate {
            target: Some(2),
            method: 1,
        };
        services
            .open(
                0,
                Device::Ring {
                    form: 1,
                    handlers: vec![handler],
                },
            )
            .unwrap();
        let mut roots = Vec::new();
        services.trace(0, &mut roots);
        assert_eq!(roots, [Value::Reference(1), handler]);
        let now = Duration::from_secs(2);
        assert!(services.wheel(2, 120, now).is_none());
        let (callbacks, first) = services.wheel(1, 120, now).unwrap();
        assert_eq!(callbacks, [handler]);
        assert_eq!(
            first,
            [Value::Double(0), Value::Double(0.0625f64.to_bits())]
        );
        let (_, next) = services
            .wheel(1, -120, now + Duration::from_millis(250))
            .unwrap();
        assert_eq!(
            next,
            [
                Value::Double((-0.25f64).to_bits()),
                Value::Double((-0.0625f64).to_bits())
            ]
        );
        services.sweep(&[false, true, true]);
        assert!(!services.active());
        assert!(services.wheel(1, 120, now).is_none());
    }
}
