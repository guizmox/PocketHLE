//! Only advertise properties with a managed getter backed by the virtual device.
use super::{Fault, Machine, Member, Value};
use pocket_gles::Acceleration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Group {
    Root,
    Hardware,
    Vertex,
    Surface,
    Alpha,
}

impl Group {
    pub fn of(value: Value) -> Option<Self> {
        Some(match value {
            Value::DeviceCaps => Self::Root,
            Value::HardwareCaps => Self::Hardware,
            Value::VertexProcessingCaps => Self::Vertex,
            Value::SurfaceCaps => Self::Surface,
            Value::ComparisonCaps => Self::Alpha,
            _ => return None,
        })
    }
    pub fn properties(self, machine: &mut Machine) -> Result<Value, Fault> {
        let ids = PROPERTIES
            .iter()
            .enumerate()
            .filter(|(_, p)| p.owner == self)
            .map(|(i, _)| Value::CapsProperty(i));
        let array = machine.service_array(ids.clone().count(), Value::Null)?;
        for (slot, id) in machine
            .array_mut(array)
            .ok_or(Fault::Reference)?
            .iter_mut()
            .zip(ids)
        {
            *slot = id;
        }
        Ok(array)
    }
}

pub struct Property {
    owner: Group,
    pub name: &'static str,
    getter: Member,
    value: Source,
}

enum Source {
    Fixed(Value),
    Hardware(fn(Acceleration) -> bool),
}
impl Property {
    pub fn read(
        &self,
        owner: Value,
        hardware: impl FnOnce() -> Acceleration,
    ) -> Result<Value, Fault> {
        if Group::of(owner) != Some(self.owner) {
            return Err(Fault::InvalidD3dmCall);
        }
        Ok(match self.value {
            Source::Fixed(value) => value,
            Source::Hardware(select) => Value::Boolean(select(hardware())),
        })
    }
}
pub fn property(getter: Member) -> Option<&'static Property> {
    PROPERTIES.iter().find(|p| p.getter == getter)
}

const fn field(owner: Group, name: &'static str, getter: Member, value: Value) -> Property {
    Property {
        owner,
        name,
        getter,
        value: Source::Fixed(value),
    }
}
const fn hardware(
    owner: Group,
    name: &'static str,
    getter: Member,
    select: fn(Acceleration) -> bool,
) -> Property {
    Property {
        owner,
        name,
        getter,
        value: Source::Hardware(select),
    }
}
const fn comparison(index: usize) -> Property {
    field(
        Alpha,
        crate::metadata::d3dm::ALPHA_COMPARISONS[index],
        Member::AlphaComparison(index),
        Boolean(true),
    )
}
use Group::*;
use Value::Boolean;
pub const PROPERTIES: &[Property] = &[
    field(
        Root,
        "AdapterOrdinal",
        Member::AdapterOrdinal,
        Value::Int(0),
    ),
    field(
        Root,
        "DeviceCaps",
        Member::HardwareCaps,
        Value::HardwareCaps,
    ),
    field(
        Root,
        "VertexProcessingCaps",
        Member::VertexCaps,
        Value::VertexProcessingCaps,
    ),
    field(Root, "SurfaceCaps", Member::SurfaceCaps, Value::SurfaceCaps),
    field(
        Root,
        "AlphaCompareCaps",
        Member::ComparisonCaps,
        Value::ComparisonCaps,
    ),
    field(
        Root,
        "MaxTextureBlendStages",
        Member::MaxTextureBlendStages,
        Value::Int(pocket_d3dm::MAX_STAGES as i32),
    ),
    field(
        Root,
        "MaxSimultaneousTextures",
        Member::MaxSimultaneousTextures,
        Value::Int(pocket_d3dm::MAX_STAGES as i32),
    ),
    hardware(
        Group::Hardware,
        "SupportsHardwareTransformAndLight",
        Member::HardwareLighting,
        |caps| caps.transform_and_light,
    ),
    hardware(
        Group::Hardware,
        "SupportsHardwareRasterization",
        Member::HardwareRasterization,
        |caps| caps.rasterization,
    ),
    field(
        Vertex,
        "SupportsPositionalLights",
        Member::PositionalLights,
        Boolean(true),
    ),
    // Every accelerated backend requires native array and element stores.
    // Software GL may accept both targets, but provides no video memory.
    hardware(
        Surface,
        "SupportsVidVertexBuffer",
        Member::VideoVertexBuffer,
        |caps| caps.rasterization,
    ),
    hardware(
        Surface,
        "SupportsVidIndexBuffer",
        Member::VideoIndexBuffer,
        |caps| caps.rasterization,
    ),
    comparison(0),
    comparison(1),
    comparison(2),
    comparison(3),
    comparison(4),
    comparison(5),
    comparison(6),
    comparison(7),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hardware_properties_consult_the_renderer() {
        for (rasterization, transform_and_light) in [(false, false), (true, false), (true, true)] {
            let caps = Acceleration {
                rasterization,
                transform_and_light,
            };
            for (getter, expected) in [
                (Member::HardwareLighting, transform_and_light),
                (Member::HardwareRasterization, rasterization),
            ] {
                assert_eq!(
                    property(getter).unwrap().read(Value::HardwareCaps, || caps),
                    Ok(Boolean(expected))
                );
            }
            for getter in [Member::VideoVertexBuffer, Member::VideoIndexBuffer] {
                assert_eq!(
                    property(getter).unwrap().read(Value::SurfaceCaps, || caps),
                    Ok(Boolean(rasterization))
                );
            }
        }
    }
    #[test]
    fn properties_have_distinct_getters_and_validate_the_receiver() {
        for p in PROPERTIES {
            let direct = property(p.getter).unwrap();
            assert_eq!(direct.name, p.name);
            assert_eq!(direct.owner, p.owner);
            assert_eq!(
                p.read(Value::AdapterDetails, || unreachable!()),
                Err(Fault::InvalidD3dmCall)
            );
            assert_eq!(
                p.read(Value::DeviceCaps, || unreachable!()).is_ok(),
                p.owner == Root
            );
        }
    }
}
