//! Managed properties can be inspected before Light.Update commits a supported light.
use super::{fault, Fault, Graphics, Member, Value};
use pocket_d3dm::Light as DeviceLight;

#[derive(Clone, Copy)]
pub(super) struct Light {
    pub id: usize,
    kind: i32,
    diffuse: u32,
    direction: [f32; 3],
    position: [f32; 3],
    attenuation: [f32; 3],
    range: f32,
}
impl Light {
    pub fn new(id: usize) -> Self {
        Self {
            id,
            kind: 3,
            diffuse: u32::MAX,
            direction: [0., 0., 1.],
            position: [0.; 3],
            attenuation: [0.; 3],
            range: f32::MAX,
        }
    }

    fn update(&self, target: &mut DeviceLight) -> Result<(), Fault> {
        match self.kind {
            1 => target.set_point(self.position, self.range, self.attenuation),
            3 => target.set_direction(self.direction),
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        .map_err(fault)?;
        target.diffuse = self.diffuse;
        Ok(())
    }
}

impl Graphics {
    pub(super) fn light_call(
        &mut self,
        member: Member,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Float, Int, Reference, Vector3};
        let [Reference(id), params @ ..] = args else {
            return Err(Fault::InvalidD3dmCall);
        };
        let d = self.display.as_mut().ok_or(Fault::InvalidD3dmCall)?;
        let (light, target) = d
            .lights
            .iter_mut()
            .zip(&mut d.device.lights)
            .find_map(|(slot, target)| slot.as_mut().filter(|l| l.id == *id).map(|l| (l, target)))
            .ok_or(Fault::InvalidD3dmCall)?;
        match (member, params) {
            (Member::LightType, [Int(kind @ 1..=3)]) => light.kind = *kind,
            (Member::GetLightType, []) => return Ok(Some(Int(light.kind))),
            (Member::LightRange, [Float(bits)]) => {
                let range = f32::from_bits(*bits);
                if !range.is_finite() || range < 0. {
                    return Err(Fault::InvalidD3dmCall);
                }
                light.range = range;
            }
            (Member::LightDiffuse, [Int(color)]) => light.diffuse = *color as u32,
            (Member::LightDirection, [Vector3(direction)]) => {
                light.direction = direction.map(f32::from_bits)
            }
            (Member::GetDirection, []) => {
                return Ok(Some(Vector3(light.direction.map(f32::to_bits))))
            }
            (Member::LightPosition, [Vector3(position)]) => {
                light.position = position.map(f32::from_bits);
            }
            (Member::GetPosition, []) => {
                return Ok(Some(Vector3(light.position.map(f32::to_bits))))
            }
            (Member::LightAttenuation(index), [Float(bits)]) => {
                let value = f32::from_bits(*bits);
                if !value.is_finite() || value < 0. {
                    return Err(Fault::InvalidD3dmCall);
                }
                light.attenuation[index] = value;
            }
            (Member::LightUpdate, []) => light.update(target)?,
            (Member::LightEnabled, [Int(enabled)]) => {
                if *enabled != 0 {
                    light.update(target)?;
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
    fn failed_updates_preserve_the_committed_light() {
        let mut target = DeviceLight::default();
        let mut light = Light::new(1);
        light.diffuse = 0xff123456;
        light.kind = 2;
        assert_eq!(light.update(&mut target), Err(Fault::UnsupportedD3dmState));
        assert_eq!(target.diffuse, u32::MAX);
        light.kind = 3;
        light.direction = [0.; 3];
        assert_eq!(light.update(&mut target), Err(Fault::InvalidD3dmCall));
        assert_eq!(target.diffuse, u32::MAX);
        light.direction = [0., -1., 0.];
        light.update(&mut target).unwrap();
        assert_eq!(target.diffuse, light.diffuse);
    }

    #[test]
    fn point_updates_validate_before_replacing_an_enabled_light() {
        let mut light = Light::new(1);
        light.kind = 1;
        light.diffuse = 0xff123456;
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
