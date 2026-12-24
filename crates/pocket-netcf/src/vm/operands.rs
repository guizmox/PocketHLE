//! Stack operands for array and indirect memory instructions.
use super::{Environment, Fault, Instruction, Machine, Value};

fn array_index(stack: &mut Vec<Value>) -> Result<usize, Fault> {
    match stack.pop() {
        Some(Value::Int(index)) => Ok(index as usize),
        _ => Err(Fault::Stack),
    }
}
fn array_reference(stack: &mut Vec<Value>) -> Result<usize, Fault> {
    match stack.pop() {
        Some(Value::Reference(id)) => Ok(id),
        _ => Err(Fault::Reference),
    }
}
impl Machine {
    pub(super) fn push_array_length(&self, stack: &mut Vec<Value>) -> Result<(), Fault> {
        let array = stack.pop().ok_or(Fault::Stack)?;
        let length = self.array_len(array).ok_or(Fault::Reference)?;
        stack.push(Value::Int(
            i32::try_from(length).map_err(|_| Fault::ArrayLength)?,
        ));
        Ok(())
    }
    pub(super) fn load_array_element(
        &self,
        stack: &mut Vec<Value>,
        address: bool,
    ) -> Result<(), Fault> {
        let index = array_index(stack)?;
        // ldelema requires a concrete reference. ldelem also accepts packed arrays.
        let result = if address {
            let id = array_reference(stack)?;
            self.element(Value::Reference(id), index)
                .ok_or(Fault::ArrayLength)?;
            Value::ArrayAddress(id, index)
        } else {
            let array = stack.pop().ok_or(Fault::Stack)?;
            self.element(array, index).ok_or(Fault::ArrayLength)?
        };
        stack.push(result);
        Ok(())
    }
    pub(super) fn store_array_element(&mut self, stack: &mut Vec<Value>) -> Result<(), Fault> {
        let value = stack.pop().ok_or(Fault::Stack)?;
        let index = array_index(stack)?;
        let id = array_reference(stack)?;
        self.store_element(Value::Reference(id), index, value)
    }
    pub(super) fn load_indirect(
        &mut self,
        stack: &mut Vec<Value>,
        reference: bool,
    ) -> Result<(), Fault> {
        let address = stack.pop().ok_or(Fault::Stack)?;
        let value = self.read_address(address).ok_or(Fault::Reference)?;
        if reference && !value.is_reference() {
            return Err(Fault::Stack);
        }
        stack.push(value);
        Ok(())
    }
    pub(super) fn store_indirect(
        &mut self,
        stack: &mut Vec<Value>,
        instruction: Instruction,
    ) -> Result<(), Fault> {
        let value = stack.pop().ok_or(Fault::Stack)?;
        if instruction == Instruction::StoreIndirectRef && !value.is_reference() {
            return Err(Fault::Stack);
        }
        let address = stack.pop().ok_or(Fault::Stack)?;
        if instruction == Instruction::StoreIndirectFloat && !matches!(value, Value::Float(_)) {
            return Err(Fault::Stack);
        }
        self.write_address(address, value)
    }
    pub(super) fn allocate_array<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        token: u32,
        element_type: u32,
        stack: &mut Vec<Value>,
    ) -> Result<(), Fault> {
        let Some(Value::Int(length)) = stack.pop() else {
            return Err(Fault::Stack);
        };
        let length = usize::try_from(length).map_err(|_| Fault::ArrayLength)?;
        let ty = environment.resolve_type(token, element_type);
        let array = if environment.byte_element(ty) {
            self.new_bytes(length, environment.packed_uploads())?
        } else {
            self.service_array(length, environment.array_element_default(ty))?
        };
        stack.push(array);
        Ok(())
    }
}

impl Machine {
    pub(super) fn test_instance<'image>(
        &self,
        environment: &impl Environment<'image>,
        ty: u32,
        stack: &mut [Value],
    ) -> Result<(), Fault> {
        let value = stack.last_mut().ok_or(Fault::Stack)?;
        if *value != Value::Null
            && !environment
                .is_instance(self, ty, *value)
                .ok_or(Fault::UnsupportedValueType(ty))?
        {
            *value = Value::Null;
        }
        Ok(())
    }
    pub(super) fn check_cast<'image>(
        &self,
        environment: &impl Environment<'image>,
        ty: u32,
        stack: &[Value],
    ) -> Result<(), Fault> {
        match stack.last() {
            Some(value @ Value::Adapter)
                if environment.is_instance(self, ty, *value) == Some(true) =>
            {
                Ok(())
            }
            Some(Value::Reference(_) | Value::Image(_) | Value::Null) => Ok(()),
            _ => Err(Fault::ManagedException),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn element_address_and_value_share_bounds_checks() {
        let mut machine = Machine::new(1000);
        let array = machine.byte_array(&[1, 2, 3]).unwrap();
        let mut stack = vec![array, Value::Int(1), Value::Int(7)];
        machine.store_array_element(&mut stack).unwrap();
        assert!(stack.is_empty());
        stack.extend([array, Value::Int(1)]);
        machine.load_array_element(&mut stack, false).unwrap();
        assert_eq!(stack.pop(), Some(Value::Int(7)));
        for index in [-1, 3] {
            for address in [false, true] {
                stack.extend([array, Value::Int(index)]);
                assert_eq!(
                    machine.load_array_element(&mut stack, address),
                    Err(Fault::ArrayLength)
                );
                assert!(stack.is_empty());
            }
        }
    }

    #[test]
    fn invalid_index_is_reported_before_invalid_reference() {
        let machine = Machine::new(1000);
        let mut stack = vec![Value::Int(0), Value::Long(1)];
        assert_eq!(
            machine.load_array_element(&mut stack, true),
            Err(Fault::Stack)
        );
        assert_eq!(stack, [Value::Int(0)]);
        stack.push(Value::Int(0));
        assert_eq!(
            machine.load_array_element(&mut stack, true),
            Err(Fault::Reference)
        );
    }
}
