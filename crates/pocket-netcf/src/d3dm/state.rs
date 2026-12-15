//! Translate managed device states without exposing renderer constants to the guest.
use super::{fault, Device, Fault, Member};

#[derive(Clone, Copy)]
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
pub(super) fn texture(device: &mut Device, member: Member, value: i32) -> Result<(), Fault> {
    let mut sampler = device.sampler();
    match (member, value) {
        (Member::AlphaOperation, 1 | 2) => {
            return device.select_texture_alpha(value == 2).map_err(fault)
        }
        (Member::MinFilter, 1 | 2) => sampler.linear_min = value == 2,
        (Member::MagFilter, 1 | 2) => sampler.linear_mag = value == 2,
        (Member::MipFilter, 0 | 2) => sampler.linear_mip = value == 2,
        (Member::AddressU, 1 | 3) => sampler.clamp_u = value == 3,
        (Member::AddressV, 1 | 3) => sampler.clamp_v = value == 3,
        _ => return Err(Fault::UnsupportedD3dmState),
    }
    device.set_sampler(sampler).map_err(fault)
}
