//! Translate managed device states without exposing renderer constants to the guest.
use super::{fault, Device, Fault, Member};
use crate::metadata::d3dm::StageProperty;
use pocket_d3dm::{TextureStage, MAX_STAGES};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Alpha {
    blend: bool,
    src: u32,
    dst: u32,
    test: bool,
    reference: u8,
    comparison: u32,
}
impl Default for Alpha {
    fn default() -> Self {
        Self {
            blend: false,
            src: 2,
            dst: 1,
            test: false,
            reference: 0,
            comparison: 8,
        }
    }
}
impl Alpha {
    pub fn set(&mut self, device: &mut Device, member: Member, value: i32) -> Result<(), Fault> {
        let mut next = *self;
        match member {
            Member::BlendEnable => next.blend = value != 0,
            Member::SourceBlend => next.src = value as u32,
            Member::DestinationBlend => next.dst = value as u32,
            Member::AlphaTest => next.test = value != 0,
            Member::ReferenceAlpha => {
                next.reference = u8::try_from(value).map_err(|_| Fault::InvalidD3dmCall)?
            }
            Member::AlphaFunction => next.comparison = value as u32,
            _ => return Err(Fault::UnsupportedD3dmState),
        }
        match member {
            Member::BlendEnable | Member::SourceBlend | Member::DestinationBlend => {
                device.set_blend(next.blend, next.src, next.dst)
            }
            _ => device.set_alpha_test(next.test, next.reference, next.comparison),
        }
        .map_err(fault)?;
        *self = next;
        Ok(())
    }
}

pub(super) fn get(stage: &TextureStage, property: StageProperty) -> i32 {
    use StageProperty::*;
    match property {
        ColorOperation => stage.color.operation as i32,
        AlphaOperation => stage.alpha.operation as i32,
        ColorArgument1 => stage.color.first as i32,
        ColorArgument2 => stage.color.second as i32,
        AlphaArgument1 => stage.alpha.first as i32,
        AlphaArgument2 => stage.alpha.second as i32,
        TextureCoordinateIndex => stage.coordinate as i32,
        MinFilter => 1 + i32::from(stage.sampler.linear_min),
        MagFilter => 1 + i32::from(stage.sampler.linear_mag),
        MipFilter => 2 * i32::from(stage.sampler.linear_mip) + i32::from(stage.sampler.point_mip),
        AddressU => 1 + 2 * i32::from(stage.sampler.clamp_u),
        AddressV => 1 + 2 * i32::from(stage.sampler.clamp_v),
    }
}

pub(super) fn set(
    stage: &mut TextureStage,
    property: StageProperty,
    value: i32,
) -> Result<(), Fault> {
    use StageProperty::*;
    match (property, value) {
        (ColorOperation, v) => stage.color.operation = v.try_into().map_err(fault)?,
        (AlphaOperation, v) => stage.alpha.operation = v.try_into().map_err(fault)?,
        (ColorArgument1, v) => stage.color.first = v.try_into().map_err(fault)?,
        (ColorArgument2, v) => stage.color.second = v.try_into().map_err(fault)?,
        (AlphaArgument1, v) => stage.alpha.first = v.try_into().map_err(fault)?,
        (AlphaArgument2, v) => stage.alpha.second = v.try_into().map_err(fault)?,
        (TextureCoordinateIndex, v) if (v as usize) < MAX_STAGES => stage.coordinate = v as usize,
        (MinFilter, 1 | 2) => stage.sampler.linear_min = value == 2,
        (MagFilter, 1 | 2) => stage.sampler.linear_mag = value == 2,
        (MipFilter, 0..=2) => {
            stage.sampler.linear_mip = value == 2;
            stage.sampler.point_mip = value == 1
        }
        (AddressU, 1 | 3) => stage.sampler.clamp_u = value == 3,
        (AddressV, 1 | 3) => stage.sampler.clamp_v = value == 3,
        _ => return Err(Fault::UnsupportedD3dmState),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use StageProperty::*;

    #[test]
    fn texture_properties_are_local_to_each_stage() {
        let mut d = Device::new((16, 16), false, 1).unwrap();
        assert_eq!(get(&d.stages[0], ColorOperation), 4);
        for (i, s) in d.stages.iter().enumerate().skip(1) {
            assert_eq!(get(s, ColorOperation), 1);
            assert_eq!(get(s, TextureCoordinateIndex), i as i32);
        }
        for (property, value, invalid) in [
            (ColorOperation, 7, 0),
            (AlphaOperation, 4, 11),
            (AlphaArgument2, 0, -1),
            (ColorArgument1, 1, 3),
            (TextureCoordinateIndex, 0, 4),
            (AddressU, 3, 2),
            (AddressV, 3, 0),
            (MinFilter, 2, 3),
            (MagFilter, 2, 0),
            (MipFilter, 2, 3),
        ] {
            let previous = get(&d.stages[0], property);
            set(&mut d.stages[1], property, value).unwrap();
            assert!(set(&mut d.stages[1], property, invalid).is_err());
            assert_eq!(get(&d.stages[1], property), value);
            assert_eq!(get(&d.stages[0], property), previous);
        }
    }
}
