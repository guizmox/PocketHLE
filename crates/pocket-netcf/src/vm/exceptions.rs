//! Preserve the original managed object across local and nested catch handlers.
use super::{Environment, ExceptionClause, Fault, Machine, Object, Value};
use std::collections::BTreeMap;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Exception {
    pub(super) constructor: u32,
    base: u32,
    pub(super) fields: BTreeMap<u32, Value>,
    pub(super) message: Value,
}

impl Machine {
    pub(crate) fn initialize_exception(
        &mut self,
        object: Value,
        base: u32,
        message: Value,
    ) -> Result<(), Fault> {
        let Value::Reference(id) = object else {
            return Err(Fault::Reference);
        };
        if !matches!(message, Value::HostString(_) | Value::StringToken(_)) {
            return Err(Fault::InvalidSignature);
        }
        let slot = self
            .objects
            .get_mut(id)
            .and_then(Option::as_mut)
            .ok_or(Fault::Reference)?;
        let Object::Instance {
            constructor,
            fields,
        } = slot
        else {
            return Err(Fault::Reference);
        };
        *slot = Object::Exception(Box::new(Exception {
            constructor: *constructor,
            base,
            fields: std::mem::take(fields),
            message,
        }));
        Ok(())
    }

    fn exception(&self, object: Value) -> Option<(usize, &Exception)> {
        let Value::Reference(id) = object else {
            return None;
        };
        let Object::Exception(e) = self.objects.get(id)?.as_ref()? else {
            return None;
        };
        Some((id, e))
    }

    pub(crate) fn exception_message(&self, object: Value) -> Result<Value, Fault> {
        self.exception(object)
            .map(|(_, e)| e.message)
            .ok_or(Fault::Reference)
    }

    pub(super) fn thrown(&self, object: Value) -> Fault {
        match self.exception(object) {
            Some((id, e)) => Fault::Thrown {
                id,
                constructor: e.constructor,
                base: e.base,
            },
            None => Fault::ManagedException,
        }
    }

    pub(super) fn catch<'image>(
        &mut self,
        environment: &impl Environment<'image>,
        clauses: &[ExceptionClause],
        offset: usize,
        fault: Fault,
        stack: &mut Vec<Value>,
    ) -> Result<usize, Fault> {
        let handler = clauses
            .iter()
            .filter(|clause| {
                clause.flags == 0
                    && (clause.try_start..clause.try_end).contains(&offset)
                    && environment.catches(clause.exception, &fault)
            })
            .min_by_key(|clause| clause.try_end - clause.try_start);
        let Some(handler) = handler else {
            return Err(fault);
        };
        stack.clear();
        stack.push(match fault {
            Fault::Thrown { id, .. } => Value::Reference(id),
            _ => self.allocate(Object::Instance {
                constructor: 0,
                fields: BTreeMap::new(),
            })?,
        });
        Ok(handler.handler_start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Signature;

    struct Program;
    impl Environment<'static> for Program {
        fn signature(&self, _: u32) -> Option<Signature> {
            Some(Signature {
                parameters: 1,
                instance: false,
                returns_value: true,
            })
        }

        fn body(&self, token: u32) -> Option<&'static [u8]> {
            match token {
                // ldarg.0, throw, handler: ret
                1 | 2 => Some(&[0x02, 0x7a, 0x2a]),
                // ldarg.0, call 2, ret, handler: ret
                3 => Some(&[0x02, 0x28, 2, 0, 0, 0, 0x2a, 0x2a]),
                _ => None,
            }
        }

        fn exception_clauses(&self, token: u32) -> Vec<ExceptionClause> {
            let handler = if token == 3 { 7 } else { 2 };
            vec![ExceptionClause {
                flags: 0,
                try_start: 0,
                try_end: handler,
                handler_start: handler,
                handler_end: handler + 1,
                exception: token,
            }]
        }

        fn catches(&self, ty: u32, fault: &Fault) -> bool {
            ty != 2 && matches!(fault, Fault::Thrown { base: 42, .. })
        }

        fn static_field(&mut self, _: u32) -> Result<Value, Fault> {
            Err(Fault::Reference)
        }
        fn call(
            &mut self,
            _: &mut Machine,
            _: usize,
            token: u32,
            _: &[Value],
        ) -> Result<Option<Value>, Fault> {
            Err(Fault::UnsupportedCall(token))
        }
    }

    #[test]
    fn local_and_outer_handlers_receive_the_same_exception_with_its_fields() {
        let mut machine = Machine::new(100);
        let object = machine
            .allocate(Object::Instance {
                constructor: 7,
                fields: BTreeMap::from([(1, Value::Int(5))]),
            })
            .unwrap();
        let message = Value::HostString(0);
        machine.initialize_exception(object, 42, message).unwrap();
        assert_eq!(
            machine.invoke(&mut Program, 2, &[object], 0),
            Err(machine.thrown(object))
        );
        for method in [1, 3] {
            assert_eq!(
                machine.invoke(&mut Program, method, &[object], 0),
                Ok(Some(object))
            );
        }
        let mut traced = Vec::new();
        machine.collect([object], |value, _| traced.push(value));
        assert!(traced.contains(&message));
        assert_eq!(machine.exception_message(object), Ok(message));
        assert_eq!(machine.fields(object).unwrap()[&1], Value::Int(5));
    }
}
