//! Only advertise properties with a managed getter backed by the virtual device.
use super::{Fault, Machine, Member, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    value: Value,
}
impl Property {
    pub fn read(&self, owner: Value) -> Result<Value, Fault> {
        if Group::of(owner) != Some(self.owner) {
            return Err(Fault::InvalidD3dmCall);
        }
        Ok(self.value)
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
        value,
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
    // A host GL context does not guarantee hardware acceleration.
    field(
        Hardware,
        "SupportsHardwareTransformAndLight",
        Member::HardwareLighting,
        Boolean(false),
    ),
    field(
        Hardware,
        "SupportsHardwareRasterization",
        Member::HardwareRasterization,
        Boolean(false),
    ),
    field(
        Vertex,
        "SupportsPositionalLights",
        Member::PositionalLights,
        Boolean(true),
    ),
    // Managed buffers reside in system memory.
    field(
        Surface,
        "SupportsVidVertexBuffer",
        Member::VideoVertexBuffer,
        Boolean(false),
    ),
    field(
        Surface,
        "SupportsVidIndexBuffer",
        Member::VideoIndexBuffer,
        Boolean(false),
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
    fn properties_have_distinct_getters_and_validate_the_receiver() {
        for p in PROPERTIES {
            let direct = property(p.getter).unwrap();
            assert_eq!(direct.name, p.name);
            assert_eq!(direct.owner, p.owner);
            assert_eq!(p.read(Value::AdapterDetails), Err(Fault::InvalidD3dmCall));
            assert_eq!(p.read(Value::DeviceCaps).is_ok(), p.owner == Root);
        }
    }
}
