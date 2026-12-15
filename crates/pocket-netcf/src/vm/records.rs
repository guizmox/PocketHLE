//! Local structures share immutable field maps. Updating a managed address
//! publishes a new map so copied value types never alias mutable storage.
use super::{Fault, Machine, Object, Value};
use std::collections::BTreeMap;

// A record ID identifies storage, not a boxed object. Compare the union of
// explicit fields, resolving omitted fields from their declared CLI types.
pub(super) struct Equality<'a> {
    pub objects: &'a [Option<Object>],
    pub remaining: &'a mut usize,
    pub default: &'a dyn Fn(u32) -> Value,
    pub string: &'a dyn Fn(Value) -> Option<String>,
}

impl<'a> Equality<'a> {
    fn fields(&self, id: Option<usize>) -> Result<&'a BTreeMap<u32, Value>, Fault> {
        static EMPTY: BTreeMap<u32, Value> = BTreeMap::new();
        let Some(id) = id else { return Ok(&EMPTY) };
        match self.objects.get(id) {
            Some(Some(Object::Instance { fields, .. })) => Ok(fields),
            _ => Err(Fault::Reference),
        }
    }

    pub fn equal(&mut self, a: Value, b: Value, depth: usize) -> Result<bool, Fault> {
        use Value::*;
        if depth >= 64 {
            return Err(Fault::Budget);
        }
        *self.remaining = self.remaining.checked_sub(1).ok_or(Fault::Budget)?;
        if a == b {
            return Ok(true);
        }
        match (a, b) {
            (Record(x), Record(y)) => {
                let (left, right) = (self.fields(x)?, self.fields(y)?);
                for key in left
                    .keys()
                    .chain(right.keys().filter(|k| !left.contains_key(k)))
                {
                    let read = |map: &BTreeMap<u32, Value>| {
                        map.get(key)
                            .copied()
                            .unwrap_or_else(|| (self.default)(*key))
                    };
                    if !self.equal(read(left), read(right), depth + 1)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Float(x), Float(y)) => {
                let (x, y) = (f32::from_bits(x), f32::from_bits(y));
                Ok(x == y || (x.is_nan() && y.is_nan()))
            }
            (Double(x), Double(y)) => {
                let (x, y) = (f64::from_bits(x), f64::from_bits(y));
                Ok(x == y || (x.is_nan() && y.is_nan()))
            }
            (StringToken(_) | HostString(_), StringToken(_) | HostString(_)) => {
                let x = (self.string)(a).ok_or(Fault::Reference)?;
                let y = (self.string)(b).ok_or(Fault::Reference)?;
                *self.remaining = self
                    .remaining
                    .checked_sub(x.len().max(y.len()))
                    .ok_or(Fault::Budget)?;
                Ok(x == y)
            }
            _ => Ok(false),
        }
    }
}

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
    #[test]
    fn remove_compares_record_fields() {
        let mut m = Machine::new(1024);
        let empty = Value::Record(None);
        let a = m.with_field(empty, 1, Value::Int(7)).unwrap();
        let b = m.with_field(empty, 1, Value::Int(7)).unwrap();
        let b = m.with_field(b, 2, Value::Int(0)).unwrap();
        let first = m.with_field(empty, 3, a).unwrap();
        let second = m.with_field(empty, 3, b).unwrap();
        let list = Value::Reference(m.service_identity().unwrap());
        m.list(".ctor", &[list]).unwrap().unwrap();
        for v in [first, a] {
            m.list("Add", &[list, v]).unwrap().unwrap();
        }
        let mut remove = |v| m.list_remove(list, v, |_| Value::Int(0), |_| None).unwrap();
        assert!(!remove(empty));
        assert!(remove(second));
        assert!(!remove(second));
        assert!(remove(b));
    }
    #[test]
    fn remove_preserves_reference_identity_and_is_atomic_on_budget_failure() {
        let mut m = Machine::new(1024);
        let list = Value::Reference(m.service_identity().unwrap());
        let a = Value::Reference(m.service_identity().unwrap());
        let b = Value::Reference(m.service_identity().unwrap());
        m.list(".ctor", &[list]).unwrap().unwrap();
        m.list("Add", &[list, a]).unwrap().unwrap();
        assert!(!m.list_remove(list, b, |_| Value::Null, |_| None).unwrap());
        m.reset_budget(0);
        assert_eq!(
            m.list_remove(list, a, |_| Value::Null, |_| None),
            Err(Fault::Budget)
        );
        m.reset_budget(10);
        assert!(m.list_remove(list, a, |_| Value::Null, |_| None).unwrap());
    }
}
