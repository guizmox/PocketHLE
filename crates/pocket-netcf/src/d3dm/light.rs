//! Managed properties can be inspected before Light.Update commits a supported light.
use super::{fault, material, Fault, Graphics, Value};
use crate::metadata::d3dm::{LightColor, LightMember};
use pocket_d3dm::Light as DeviceLight;

#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum Kind {
    Point = 1,
    Directional = 3,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Light {
    pub id: usize,
    kind: Kind,
    ambient: [f32; 4],
    diffuse: [f32; 4],
    specular: [f32; 4],
    direction: [f32; 3],
    position: [f32; 3],
    attenuation: [f32; 3],
    range: f32,
}
impl Light {
    pub fn new(id: usize) -> Self {
        Self {
            id,
            kind: Kind::Directional,
            ambient: [0.; 4],
            diffuse: [1.; 4],
            specular: [0.; 4],
            direction: [0., 0., 1.],
            position: [0.; 3],
            attenuation: [0.; 3],
            range: f32::MAX,
        }
    }

    fn color(&mut self, channel: LightColor) -> &mut [f32; 4] {
        match channel {
            LightColor::Ambient => &mut self.ambient,
            LightColor::Diffuse => &mut self.diffuse,
            LightColor::Specular => &mut self.specular,
        }
    }

    fn update(&self, target: &mut DeviceLight) -> Result<(), Fault> {
        match self.kind {
            Kind::Point => target.set_point(self.position, self.range, self.attenuation),
            Kind::Directional => target.set_direction(self.direction),
        }
        .map_err(fault)?;
        target.ambient = self.ambient;
        target.diffuse = self.diffuse;
        target.specular = self.specular;
        Ok(())
    }
}

impl Graphics {
    pub(super) fn light_call(
        &mut self,
        member: LightMember,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        let [Value::Reference(id), params @ ..] = args else {
            return Err(Fault::InvalidD3dmCall);
        };
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        let (light, target) = d
            .lights
            .iter_mut()
            .zip(&mut d.device.lights)
            .find_map(|(slot, target)| slot.as_mut().filter(|l| l.id == *id).map(|l| (l, target)))
            .ok_or(Fault::InvalidD3dmCall)?;
        light.call(target, member, params)
    }
}

impl Light {
    fn call(
        &mut self,
        target: &mut DeviceLight,
        member: LightMember,
        params: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use LightMember::*;
        use Value::{Float, Int, Vector3};
        match (member, params) {
            (SetType, [Int(1)]) => self.kind = Kind::Point,
            (SetType, [Int(3)]) => self.kind = Kind::Directional,
            (GetType, []) => return Ok(Some(Int(self.kind as i32))),
            (GetEnabled, []) => return Ok(Some(Int(target.enabled as i32))),
            (GetRange, []) => return Ok(Some(Float(self.range.to_bits()))),
            (GetAttenuation(i), []) => return Ok(Some(Float(self.attenuation[i].to_bits()))),
            (SetRange | SetAttenuation(_), [Float(bits)]) => {
                let value = f32::from_bits(*bits);
                if !value.is_finite() || value < 0. {
                    return Err(Fault::InvalidD3dmCall);
                }
                if let SetAttenuation(i) = member {
                    self.attenuation[i] = value;
                } else {
                    self.range = value;
                }
            }
            (SetColor(channel), [value]) => *self.color(channel) = material::decode_color(*value)?,
            (GetColor(channel), []) => return Ok(Some(material::to_argb(*self.color(channel)))),
            (GetColorValue(channel), []) => {
                return Ok(Some(Value::ColorValue(
                    self.color(channel).map(f32::to_bits),
                )))
            }
            (SetDirection, [Vector3(direction)]) => self.direction = direction.map(f32::from_bits),
            (GetDirection, []) => return Ok(Some(Vector3(self.direction.map(f32::to_bits)))),
            (SetPosition, [Vector3(position)]) => {
                self.position = position.map(f32::from_bits);
            }
            (GetPosition, []) => return Ok(Some(Vector3(self.position.map(f32::to_bits)))),
            (Update, []) => self.update(target)?,
            (SetEnabled, [Int(enabled)]) => {
                if *enabled != 0 {
                    self.update(target)?;
                }
                target.enabled = *enabled != 0;
            }
            _ => return Err(Fault::InvalidD3dmCall),
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_are_staged_and_preserve_float_precision() {
        use LightMember::*;
        use Value::{ColorValue, Int};
        let mut light = Light::new(1);
        let mut target = DeviceLight::default();
        assert_eq!(
            light.call(&mut target, SetType, &[Int(2)]),
            Err(Fault::InvalidD3dmCall)
        );
        assert_eq!(light.call(&mut target, GetType, &[]), Ok(Some(Int(3))));
        let color = [0.1234, 0.5, 1., 1.];
        let value = ColorValue(color.map(f32::to_bits));
        for channel in [
            LightColor::Ambient,
            LightColor::Diffuse,
            LightColor::Specular,
        ] {
            light
                .call(&mut target, SetColor(channel), &[value])
                .unwrap();
            assert_eq!(
                light.call(&mut target, GetColorValue(channel), &[]),
                Ok(Some(value))
            );
            assert_eq!(
                light.call(&mut target, GetColor(channel), &[]),
                Ok(Some(Int(0xff1f80ffu32 as i32)))
            );
        }
        assert_eq!(target, DeviceLight::default());
        light.call(&mut target, SetEnabled, &[Int(1)]).unwrap();
        assert!(target.enabled);
        assert_eq!(target.ambient, color);
        assert_eq!(target.diffuse, color);
        assert_eq!(target.specular, color);
        light
            .call(&mut target, SetColor(LightColor::Ambient), &[Int(0)])
            .unwrap();
        assert_eq!(target.ambient, color);
        light.call(&mut target, Update, &[]).unwrap();
        assert_eq!(target.ambient, [0.; 4]);
        assert_eq!(target.specular, color);
    }

    #[test]
    fn failed_updates_preserve_the_committed_light() {
        let mut target = DeviceLight::default();
        let mut light = Light::new(1);
        light.diffuse = pocket_d3dm::rgba(0xff123456);
        light.direction = [0.; 3];
        assert_eq!(light.update(&mut target), Err(Fault::InvalidD3dmCall));
        assert_eq!(target.diffuse, [1.; 4]);
        light.direction = [0., -1., 0.];
        light.update(&mut target).unwrap();
        assert_eq!(target.diffuse, light.diffuse);
    }

    #[test]
    fn point_updates_validate_before_replacing_an_enabled_light() {
        let mut light = Light::new(1);
        light.kind = Kind::Point;
        light.diffuse = pocket_d3dm::rgba(0xff123456);
        let mut target = DeviceLight::default();
        target.enabled = true;
        let original = target;
        for coefficients in [[0.; 3], [1., -1., 0.], [f32::NAN, 0., 0.]] {
            light.attenuation = coefficients;
            assert_eq!(light.update(&mut target), Err(Fault::InvalidD3dmCall));
            assert_eq!(target, original);
        }
        light.attenuation = [0., 0.4, 0.];
        light.position = [1., 2., 3.];
        light.update(&mut target).unwrap();
        assert!(target.enabled);
        let committed = target;
        light.position[0] = f32::INFINITY;
        assert_eq!(light.update(&mut target), Err(Fault::InvalidD3dmCall));
        assert_eq!(target, committed);
    }
}
