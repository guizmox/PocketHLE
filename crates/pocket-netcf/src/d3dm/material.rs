//! Copy-on-write managed materials keep full RGBA precision off the IL stack.
use super::{Fault, Graphics, Machine, Value};
use crate::metadata::d3dm::MaterialProperty;

pub(super) fn to_argb(rgba: [f32; 4]) -> Value {
    let [r, g, b, a] = rgba.map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    Value::Int(i32::from_be_bytes([a, r, g, b]))
}

pub(super) fn decode_color(value: Value) -> Result<[f32; 4], Fault> {
    match value {
        Value::Int(argb) => Ok(pocket_d3dm::rgba(argb as u32)),
        Value::ColorValue(bits) => {
            let rgba = bits.map(f32::from_bits);
            if !rgba.iter().all(|v| v.is_finite()) {
                return Err(Fault::InvalidD3dmCall);
            }
            Ok(rgba)
        }
        _ => Err(Fault::InvalidSignature),
    }
}

impl Graphics {
    pub(crate) fn material(&self, key: Option<usize>) -> Result<pocket_d3dm::Material, Fault> {
        match key {
            None => Ok(Default::default()),
            Some(id) => self.materials.get(&id).copied().ok_or(Fault::Reference),
        }
    }
    // Material is a CLI value type. Mutating a copy must not affect its source.
    pub(super) fn set_material_field(
        &mut self,
        machine: &mut Machine,
        address: Value,
        member: MaterialProperty,
        value: Value,
    ) -> Result<(), Fault> {
        let Some(Value::Material(key)) = machine.read_address(address) else {
            return Err(Fault::InvalidD3dmCall);
        };
        let mut material = self.material(key)?;
        match (member, value) {
            (MaterialProperty::Ambient, Value::Int(argb)) => {
                material.ambient = pocket_d3dm::rgba(argb as u32)
            }
            (MaterialProperty::Diffuse, Value::Int(argb)) => {
                material.diffuse = pocket_d3dm::rgba(argb as u32)
            }
            (MaterialProperty::Specular, Value::Int(argb)) => {
                material.specular = pocket_d3dm::rgba(argb as u32)
            }
            (MaterialProperty::Sharpness, Value::Float(bits)) => {
                let power = f32::from_bits(bits);
                if !power.is_finite() || power < 0. {
                    return Err(Fault::InvalidD3dmCall);
                }
                material.sharpness = power;
            }
            (
                MaterialProperty::DiffuseColor
                | MaterialProperty::AmbientColor
                | MaterialProperty::SpecularColor,
                Value::ColorValue(_),
            ) => {
                let color = decode_color(value)?;
                match member {
                    MaterialProperty::DiffuseColor => material.diffuse = color,
                    MaterialProperty::AmbientColor => material.ambient = color,
                    _ => material.specular = color,
                }
            }
            _ => return Err(Fault::InvalidSignature),
        }
        if self.materials.len() >= 16384 {
            return Err(Fault::Budget);
        }
        let id = machine.service_identity()?;
        machine.write_address(address, Value::Material(Some(id)))?;
        self.materials.insert(id, material);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_a_material_keeps_existing_copies_and_rejects_nonfinite_values() {
        let mut g = Graphics::default();
        let mut m = Machine::new(100);
        let array = m.service_array(2, Value::Material(None)).unwrap();
        let Value::Reference(id) = array else {
            panic!()
        };
        let a = Value::ArrayAddress(id, 0);
        let b = Value::ArrayAddress(id, 1);
        let color = [0.694118, 0.2, 0.1, 1.];
        g.set_material_field(
            &mut m,
            a,
            MaterialProperty::DiffuseColor,
            Value::ColorValue(color.map(f32::to_bits)),
        )
        .unwrap();
        let first = m.read_address(a).unwrap();
        m.write_address(b, first).unwrap();
        g.set_material_field(&mut m, a, MaterialProperty::Diffuse, Value::Int(-1))
            .unwrap();
        assert_eq!(
            g.set_material_field(
                &mut m,
                b,
                MaterialProperty::Sharpness,
                Value::Float(f32::NAN.to_bits())
            ),
            Err(Fault::InvalidD3dmCall)
        );
        let live = m.collect([array], |_, _| {});
        g.sweep(&live);
        let Some(Value::Material(key)) = m.read_address(b) else {
            panic!()
        };
        assert_eq!(g.material(key).unwrap().diffuse, color);
        assert_ne!(m.read_address(a), Some(first));
        let live = m.collect([], |_, _| {});
        g.sweep(&live);
        assert!(g.materials.is_empty());
    }
}
