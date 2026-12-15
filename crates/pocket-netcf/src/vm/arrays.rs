//! Byte buffers have contiguous storage. IL still reads and writes integer stack values.
use super::{Fault, Machine, Object, Value};

impl Machine {
    pub(crate) fn charge(&mut self, units: usize) -> Result<(), Fault> {
        self.remaining = self.remaining.checked_sub(units).ok_or(Fault::Budget)?;
        Ok(())
    }
    fn charge_array(&mut self, count: usize) -> Result<(), Fault> {
        self.charge(count)?;
        self.array_budget = self.array_budget.checked_sub(count).ok_or(Fault::Budget)?;
        Ok(())
    }

    pub(crate) fn service_array(&mut self, count: usize, initial: Value) -> Result<Value, Fault> {
        self.charge_array(count)?;
        let mut values = Vec::new();
        values.try_reserve_exact(count).map_err(|_| Fault::Budget)?;
        values.resize(count, initial);
        self.allocate(Object::Array(values))
    }

    pub(super) fn new_bytes(&mut self, len: usize, packed_upload: bool) -> Result<Value, Fault> {
        // During bulk setup, charge zero-filled contiguous buffers in 32-bit
        // words. Regular callbacks and tagged arrays retain per-element costs.
        self.charge_array(if packed_upload && self.bulk_setup {
            len.div_ceil(4)
        } else {
            len
        })?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).map_err(|_| Fault::Budget)?;
        bytes.resize(len, 0);
        self.allocate(Object::Bytes(bytes))
    }
    pub fn byte_array(&mut self, data: &[u8]) -> Result<Value, Fault> {
        self.charge_array(data.len())?;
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

pub(crate) enum ArrayOperation {
    Create,
    Get,
    Set,
}

impl Machine {
    pub(crate) fn double_array(
        &mut self,
        operation: ArrayOperation,
        args: &[Value],
    ) -> Result<Option<Value>, Fault> {
        use Value::{Double, Int, Reference};
        let [Reference(id), Int(a), Int(b), rest @ ..] = args else {
            return Err(Fault::Reference);
        };
        let row = usize::try_from(*a).map_err(|_| Fault::ArrayLength)?;
        let col = usize::try_from(*b).map_err(|_| Fault::ArrayLength)?;
        if matches!(operation, ArrayOperation::Create) {
            let count = row.checked_mul(col).ok_or(Fault::Budget)?;
            self.charge_array(count)?;
            let slot = self
                .objects
                .get_mut(*id)
                .and_then(Option::as_mut)
                .ok_or(Fault::Reference)?;
            if !matches!(slot, Object::Instance { .. }) || !rest.is_empty() {
                return Err(Fault::Reference);
            }
            let mut data = Vec::new();
            data.try_reserve_exact(count).map_err(|_| Fault::Budget)?;
            data.resize(count, 0);
            *slot = Object::DoubleArray {
                rows: row,
                columns: col,
                data,
            };
            return Ok(None);
        }
        let Some(Some(Object::DoubleArray {
            rows,
            columns,
            data,
        })) = self.objects.get_mut(*id)
        else {
            return Err(Fault::Reference);
        };
        if row >= *rows || col >= *columns {
            return Err(Fault::ArrayLength);
        }
        let cell = &mut data[row * *columns + col];
        match (operation, rest) {
            (ArrayOperation::Get, []) => Ok(Some(Double(*cell))),
            (ArrayOperation::Set, [Double(value)]) => {
                *cell = *value;
                Ok(None)
            }
            _ => Err(Fault::Reference),
        }
    }
}

impl Machine {
    pub(crate) fn copy_bytes(
        &mut self,
        src: Value,
        from: usize,
        dst: Value,
        to: usize,
        count: usize,
    ) -> Result<(), Fault> {
        let (Value::Reference(a), Value::Reference(b)) = (src, dst) else {
            return Err(Fault::Reference);
        };
        let end = from.checked_add(count).ok_or(Fault::InvalidRange)?;
        let limit = to.checked_add(count).ok_or(Fault::InvalidRange)?;
        if a == b {
            let data = self.bytes_mut(src).ok_or(Fault::Reference)?;
            if end > data.len() || limit > data.len() {
                return Err(Fault::InvalidRange);
            }
            data.copy_within(from..end, to);
        } else {
            let [Some(Object::Bytes(source)), Some(Object::Bytes(dest))] = self
                .objects
                .get_disjoint_mut([a, b])
                .map_err(|_| Fault::Reference)?
            else {
                return Err(Fault::Reference);
            };
            dest.get_mut(to..limit)
                .ok_or(Fault::InvalidRange)?
                .copy_from_slice(source.get(from..end).ok_or(Fault::InvalidRange)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rectangular_bounds_do_not_alias_the_next_row() {
        use ArrayOperation::*;
        use Value::{Double, Int, Reference};
        let mut m = Machine::new(4_000_000);
        let id = Reference(m.service_identity().unwrap());
        assert_eq!(
            m.double_array(Create, &[id, Int(1000), Int(1000)]),
            Err(Fault::Budget)
        );
        m.reset_budget(100);
        m.double_array(Create, &[id, Int(2), Int(3)]).unwrap();
        let value = Double(3.25f64.to_bits());
        m.double_array(Set, &[id, Int(1), Int(0), value]).unwrap();
        for (r, c) in [(0, 3), (2, 0), (-1, 0)] {
            assert_eq!(
                m.double_array(Get, &[id, Int(r), Int(c)]),
                Err(Fault::ArrayLength)
            );
        }
        assert_eq!(
            m.double_array(Get, &[id, Int(0), Int(1)]),
            Ok(Some(Double(0)))
        );
        assert_eq!(m.double_array(Get, &[id, Int(1), Int(0)]), Ok(Some(value)));
        assert!(m.checkpoint().is_err());
        m.collect([], |_, _| {});
        assert!(m.checkpoint().is_ok());
    }

    #[test]
    fn byte_addresses_round_trip_and_keep_their_buffer_live() {
        let mut m = Machine::new(8);
        let array = m.new_bytes(2, false).unwrap();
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
