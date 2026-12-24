//! Managed field access and lazy static initialization.
use super::*;
impl Machine {
    pub(super) fn field_address<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        stack: &mut Vec<Value>,
        field: u32,
    ) -> Result<(), Fault> {
        let field = environment.resolve_field(field);
        let address = match stack.pop() {
            Some(Value::Reference(id)) => {
                self.fields(Value::Reference(id))?
                    .entry(field)
                    .or_insert_with(|| environment.field_default(field));
                Value::FieldAddress(id, field)
            }
            Some(parent) => {
                let owner = records::Owner::from_address(parent)?;
                let record = self.read_address(parent).ok_or(Fault::Reference)?;
                if self.record_field(record, field).is_none() {
                    let updated =
                        self.with_field(record, field, environment.field_default(field))?;
                    self.write_address(parent, updated)?;
                }
                Value::NestedField(owner, field)
            }
            _ => return Err(Fault::Reference),
        };
        stack.push(address);
        Ok(())
    }
    pub(super) fn load_field<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        stack: &mut Vec<Value>,
        field: u32,
    ) -> Result<(), Fault> {
        let field = environment.resolve_field(field);
        let object = stack.pop().ok_or(Fault::Stack)?;
        let object = self.read_address(object).unwrap_or(object);
        let value = if field >> 24 == 4 && matches!(object, Value::Record(_)) {
            self.record_field(object, field)
                .unwrap_or_else(|| environment.field_default(field))
        } else if field >> 24 == 4 && matches!(object, Value::Reference(_)) {
            self.fields(object)?
                .get(&field)
                .copied()
                .unwrap_or_else(|| environment.field_default(field))
        } else {
            environment
                .value_field(field, object)
                .ok_or(Fault::Reference)?
        };
        stack.push(value);
        Ok(())
    }
    pub(super) fn load_static<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        stack: &mut Vec<Value>,
        field: u32,
        depth: usize,
        instruction: Instruction,
    ) -> Result<(), Fault> {
        let field = environment.resolve_field(field);
        if !self.statics.contains_key(&field) {
            if let Some(initializer) = environment.static_initializer(field) {
                if self.initialized.insert(initializer) {
                    match self.invoke(environment, initializer, &[], depth + 1) {
                        Err(Fault::Yield) => return Err(Fault::UnsupportedSuspension),
                        result => {
                            result?;
                        }
                    }
                }
            }
        }
        let value = match self.statics.get(&field) {
            Some(value) => *value,
            None if field >> 24 == 4 => environment.field_default(field),
            None => environment.static_field(field)?,
        };
        if matches!(instruction, Instruction::StaticAddress(_)) {
            if field >> 24 != 4 {
                return Err(Fault::Reference);
            }
            self.statics.entry(field).or_insert(value);
            stack.push(Value::StaticAddress(field));
        } else {
            stack.push(value);
        };
        Ok(())
    }
    pub(super) fn store_field<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        stack: &mut Vec<Value>,
        field: u32,
        frame: usize,
        token: u32,
    ) -> Result<(), Fault> {
        let field = environment.resolve_field(field);
        let value = stack.pop().ok_or(Fault::Stack)?;
        let object = stack.pop().ok_or(Fault::Stack)?;
        if field >> 24 == 4 && matches!(object, Value::Reference(_)) {
            self.fields(object)?.insert(field, value);
        } else {
            let mut current = self.read_address(object).ok_or(Fault::Reference)?;
            if let (Value::Null, Value::LocalAddress(owner, slot)) = (current, object) {
                if owner == frame {
                    current = environment
                        .local_default(token, slot)
                        .ok_or(Fault::Reference)?;
                }
            }
            let updated = if field >> 24 == 4 && matches!(current, Value::Record(_)) {
                self.with_field(current, field, value)?
            } else {
                environment.store_value_field(self, field, current, value)?
            };
            self.write_address(object, updated)?;
        };
        Ok(())
    }
}
