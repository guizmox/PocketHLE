//! Byte buffers have contiguous storage. IL still reads and writes integer stack values.
use super::{Fault, Machine, Object, Value};

impl Machine {
    pub(crate) fn charge(&mut self, units: usize) -> Result<(), Fault> {
        self.remaining = self.remaining.checked_sub(units).ok_or(Fault::Budget)?;
        Ok(())
    }
    pub(crate) fn service_array(&mut self, count: usize, initial: Value) -> Result<Value, Fault> {
        self.charge(count)?;
        let mut values = Vec::new();
        values.try_reserve_exact(count).map_err(|_| Fault::Budget)?;
        values.resize(count, initial);
        self.allocate(Object::Array(values))
    }

    pub(super) fn new_bytes(&mut self, len: usize) -> Result<Value, Fault> {
        self.charge(len)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| Fault::Budget)?;
        bytes.resize(len, 0);
        self.allocate(Object::Bytes(bytes))
    }
    pub fn byte_array(&mut self, data: &[u8]) -> Result<Value, Fault> {
        self.charge(data.len())?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(data.len())
            .map_err(|_| Fault::Budget)?;
        bytes.extend_from_slice(data);
        self.allocate(Object::Bytes(bytes))
    }
    pub fn bytes(&self, value: Value) -> Option<&[u8]> {
        let Value::Reference(id) = value else {
            return None;
        };
        let Object::Bytes(bytes) = self.objects.get(id)?.as_ref()? else {
            return None;
        };
        Some(bytes)
    }
    pub(crate) fn bytes_mut(&mut self, value: Value) -> Option<&mut [u8]> {
        let Value::Reference(id) = value else {
            return None;
        };
        let Object::Bytes(bytes) = self.objects.get_mut(id)?.as_mut()? else {
            return None;
        };
        Some(bytes)
    }
    pub fn array(&self, reference: Value) -> Option<&[Value]> {
        let Value::Reference(index) = reference else {
            return None;
        };
        match self.objects.get(index)?.as_ref()? {
            Object::Array(elements) => Some(elements),
            _ => None,
        }
    }

    pub fn array_mut(&mut self, reference: Value) -> Option<&mut [Value]> {
        let Value::Reference(index) = reference else {
            return None;
        };
        match self.objects.get_mut(index)?.as_mut()? {
            Object::Array(elements) => Some(elements),
            _ => None,
        }
    }

    pub(super) fn array_len(&self, array: Value) -> Option<usize> {
        self.bytes(array)
            .map(<[u8]>::len)
            .or_else(|| self.array(array).map(<[Value]>::len))
    }
    pub(super) fn element(&self, array: Value, index: usize) -> Option<Value> {
        if let Some(bytes) = self.bytes(array) {
            return Some(Value::Int(i32::from(*bytes.get(index)?)));
        }
        self.array(array)?.get(index).copied()
    }
    pub(super) fn store_element(
        &mut self,
        array: Value,
        index: usize,
        value: Value,
    ) -> Result<(), Fault> {
        if let Some(bytes) = self.bytes_mut(array) {
            let Value::Int(n) = value else {
                return Err(Fault::Stack);
            };
            *bytes.get_mut(index).ok_or(Fault::ArrayLength)? = n as u8;
        } else {
            let items = self.array_mut(array).ok_or(Fault::Reference)?;
            *items.get_mut(index).ok_or(Fault::ArrayLength)? = value;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_addresses_round_trip_and_keep_their_buffer_live() {
        let mut m = Machine::new(8);
        let array = m.new_bytes(2).unwrap();
        let Value::Reference(id) = array else {
            panic!()
        };
        let addr = Value::ArrayAddress(id, 1);
        m.write_address(addr, Value::Int(-1)).unwrap();
        assert_eq!(m.read_address(addr), Some(Value::Int(255)));
        assert_eq!(m.bytes(array), Some(&[0, 255][..]));
        assert_eq!(
            m.store_element(array, 2, Value::Int(0)),
            Err(Fault::ArrayLength)
        );
        m.collect([addr], |_, _| {});
        assert_eq!(m.element(array, 1), Some(Value::Int(255)));
        m.collect([], |_, _| {});
        assert!(m.bytes(array).is_none());
    }
}
