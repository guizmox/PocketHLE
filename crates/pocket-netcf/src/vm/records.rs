//! Local structures share immutable field maps. Updating a managed address
//! publishes a new map so copied value types never alias mutable storage.
use super::{Fault, Machine, Object, Value};
use std::collections::BTreeMap;

impl Machine {
    pub(super) fn record_field(&mut self, record: Value, field: u32) -> Option<Value> {
        let Value::Record(Some(id)) = record else {
            return None;
        };
        self.fields(Value::Reference(id)).ok()?.get(&field).copied()
    }
    pub(super) fn with_field(
        &mut self,
        record: Value,
        field: u32,
        value: Value,
    ) -> Result<Value, Fault> {
        let mut fields = match record {
            Value::Record(None) => BTreeMap::new(),
            Value::Record(Some(id)) => {
                let map = self.fields(Value::Reference(id))?;
                if map.len() >= 256 && !map.contains_key(&field) {
                    return Err(Fault::Budget);
                }
                map.clone()
            }
            _ => return Err(Fault::Reference),
        };
        fields.insert(field, value);
        self.charge(fields.len())?;
        let Value::Reference(id) = self.allocate(Object::Instance {
            constructor: 0,
            fields,
        })?
        else {
            return Err(Fault::Reference);
        };
        Ok(Value::Record(Some(id)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Field(usize, u32),
    Argument(usize, u8),
    Local(usize, u8),
    Array(usize, usize),
}
impl Owner {
    pub(super) fn from_address(value: Value) -> Result<Self, Fault> {
        Ok(match value {
            Value::FieldAddress(id, f) => Self::Field(id, f),
            Value::ArgumentAddress(frame, slot) => Self::Argument(frame, slot),
            Value::LocalAddress(frame, slot) => Self::Local(frame, slot),
            Value::ArrayAddress(id, index) => Self::Array(id, index),
            _ => return Err(Fault::Reference),
        })
    }
    pub(super) fn address(self) -> Value {
        match self {
            Self::Field(id, f) => Value::FieldAddress(id, f),
            Self::Argument(frame, slot) => Value::ArgumentAddress(frame, slot),
            Self::Local(frame, slot) => Value::LocalAddress(frame, slot),
            Self::Array(id, index) => Value::ArrayAddress(id, index),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_address_writes_leave_the_original_value_unchanged() {
        let mut m = Machine::new(100);
        let owner = m.service_identity().unwrap();
        let original = m.with_field(Value::Record(None), 2, Value::Int(7)).unwrap();
        let field = Value::FieldAddress(owner, 1);
        m.write_address(field, original).unwrap();
        let nested = Value::NestedField(Owner::Field(owner, 1), 2);
        m.write_address(nested, Value::Int(8)).unwrap();
        assert_eq!(m.read_address(nested), Some(Value::Int(8)));
        assert_eq!(m.record_field(original, 2), Some(Value::Int(7)));
        m.collect([nested], |_, _| {});
        assert_eq!(m.read_address(nested), Some(Value::Int(8)));
    }
}
