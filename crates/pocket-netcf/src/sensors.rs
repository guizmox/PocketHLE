//! Managed sensor compatibility. The sample is supplied by the emulated device.

use crate::vm::Value;

pub(crate) const UPRIGHT_ACCELERATION: [f32; 3] = [0.0, 9.8, 0.0];

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Sensors {
    acceleration: [f32; 3],
}

impl Default for Sensors {
    fn default() -> Self {
        Self {
            acceleration: UPRIGHT_ACCELERATION,
        }
    }
}

impl Sensors {
    /// Approximate a compass heading from screen-plane tilt.
    pub fn tilt_heading(&self) -> f64 {
        let [x, y, _] = self.acceleration.map(f64::from);
        x.atan2(y).to_degrees().rem_euclid(360.0)
    }

    pub fn set_acceleration(&mut self, mut value: [f32; 3]) {
        if value.iter().all(|axis| axis.is_finite()) {
            // Preserve a defined screen-plane angle when both components are zero.
            if value[0] == 0.0 && value[1] == 0.0 {
                value[1] = f32::EPSILON;
            }
            self.acceleration = value;
        }
    }

    pub fn construct_vector(args: &[Value]) -> Option<Value> {
        let [Value::Double(x), Value::Double(y), Value::Double(z)] = args else {
            return None;
        };
        Some(Value::SensorVector([*x, *y, *z]))
    }

    pub(crate) fn sample(&self) -> Value {
        Value::Acceleration(self.acceleration.map(f32::to_bits))
    }
    pub(crate) fn component(vector: Value, index: usize) -> Option<Value> {
        let bits = match vector {
            Value::SensorVector(values) => *values.get(index)?,
            Value::Acceleration(values) => f64::from(f32::from_bits(*values.get(index)?)).to_bits(),
            _ => return None,
        };
        Some(Value::Double(bits))
    }

    pub fn call(&self, kind: &str, method: &str, args: &[Value]) -> Option<Option<Value>> {
        match (kind, method, args) {
            ("IGSensor" | "IDisposable", "Dispose", [Value::Sensor]) => Some(None),
            ("GSensorFactory", "CreateGSensor", []) => Some(Some(Value::Sensor)),
            ("IGSensor", "get_CurrentValue" | "GetGVector", [Value::Sensor]) => {
                Some(Some(self.sample()))
            }
            ("GVector", "get_X" | "get_Y" | "get_Z", [vector]) => {
                let index = match method {
                    "get_X" => 0,
                    "get_Y" => 1,
                    _ => 2,
                };
                Some(Some(Self::component(*vector, index)?))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gvector_constructor_and_getters_preserve_double_components() {
        let sensors = Sensors::default();
        let coordinates = [1.0_f64 + f64::EPSILON, -0.0, -9.8];
        let vector =
            Sensors::construct_vector(&coordinates.map(|n| Value::Double(n.to_bits()))).unwrap();
        for (axis, coordinate) in ["get_X", "get_Y", "get_Z"].into_iter().zip(coordinates) {
            assert_eq!(
                sensors.call("GVector", axis, &[vector]),
                Some(Some(Value::Double(coordinate.to_bits())))
            );
        }
        let sample = sensors
            .call("IGSensor", "GetGVector", &[Value::Sensor])
            .flatten()
            .unwrap();
        assert_eq!(
            sensors.call("GVector", "get_Y", &[sample]),
            Some(Some(Value::Double(
                f64::from(UPRIGHT_ACCELERATION[1]).to_bits()
            )))
        );
    }
}
