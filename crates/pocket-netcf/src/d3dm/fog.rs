//! RenderStateManager fog properties, including modes retained while disabled.
use super::{fault, Fault, Value};
use crate::metadata::d3dm::FogProperty;
use pocket_d3dm::Fog;

pub(super) fn get(fog: &Fog, property: FogProperty) -> Value {
    use FogProperty::*;
    match property {
        Enabled => Value::Int(fog.enabled as i32),
        Range => Value::Int(fog.range as i32),
        Color => Value::Int(fog.color as i32),
        Vertex => Value::Int(fog.vertex as i32),
        Table => Value::Int(fog.table as i32),
        Start => Value::Float(fog.start.to_bits()),
        End => Value::Float(fog.end.to_bits()),
        Density => Value::Float(fog.density.to_bits()),
    }
}

pub(super) fn set(fog: &mut Fog, property: FogProperty, value: Value) -> Result<(), Fault> {
    use FogProperty::*;
    let mut next = *fog;
    match (property, value) {
        (Enabled, Value::Int(v)) => next.enabled = v != 0,
        (Range, Value::Int(v)) => next.range = v != 0,
        (Color, Value::Int(v)) => next.color = v as u32,
        (Vertex, Value::Int(v)) => next.vertex = v.try_into().map_err(fault)?,
        (Table, Value::Int(v)) => next.table = v.try_into().map_err(fault)?,
        (Start, Value::Float(v)) => next.start = f32::from_bits(v),
        (End, Value::Float(v)) => next.end = f32::from_bits(v),
        (Density, Value::Float(v)) => next.density = f32::from_bits(v),
        _ => return Err(Fault::InvalidD3dmCall),
    }
    next.validate().map_err(fault)?;
    *fog = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use FogProperty::*;
    use Value::{Float, Int};

    #[test]
    fn fog_properties_round_trip_and_reject_invalid_updates() {
        let mut fog = Fog::default();
        for (property, default, value) in [
            (Enabled, Int(0), Int(1)),
            (Range, Int(0), Int(1)),
            (Color, Int(0), Int(-123)),
            (Vertex, Int(0), Int(3)),
            (Table, Int(0), Int(2)),
            (Start, Float(0), Float(2f32.to_bits())),
            (End, Float(1f32.to_bits()), Float(5f32.to_bits())),
            (Density, Float(1f32.to_bits()), Float(0.25f32.to_bits())),
        ] {
            assert_eq!(get(&fog, property), default);
            set(&mut fog, property, value).unwrap();
            assert_eq!(get(&fog, property), value);
        }
        let previous = fog;
        for (property, value) in [
            (Vertex, Int(-1)),
            (Table, Int(4)),
            (Density, Int(1)),
            (Density, Float(1.1f32.to_bits())),
            (Density, Float((-0.1f32).to_bits())),
            (Start, Float(f32::NAN.to_bits())),
            (End, Float(f32::INFINITY.to_bits())),
        ] {
            assert!(set(&mut fog, property, value).is_err());
            assert_eq!(fog, previous);
        }
    }
}
