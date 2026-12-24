//! Managed calls own argument preparation and the continuation contract.
//! The caller keeps its evaluation stack until suspension is accepted.
use super::*;
pub(super) struct CallSite<'a> {
    pub token: u32,
    pub frame: usize,
    pub depth: usize,
    pub instruction_offset: usize,
    pub clauses: &'a [ExceptionClause],
    pub returns_value: bool,
    pub finally_resume: Option<usize>,
}
impl CallSite<'_> {
    fn can_suspend(&self, requires_result: bool) -> bool {
        self.depth == self.frame
            && !self.returns_value
            && !requires_result
            && self.finally_resume.is_none()
            && self.clauses.is_empty()
    }
}
impl Machine {
    pub(super) fn prepare_call<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        instruction: Instruction,
        target: u32,
        stack: &mut Vec<Value>,
    ) -> Result<Option<PreparedCall>, Fault> {
        let method = environment
            .signature(target)
            .ok_or(Fault::MissingMethod(target))?;
        let constructor = matches!(instruction, Instruction::NewObject(_));
        if constructor && (!method.instance || method.returns_value) {
            return Err(Fault::InvalidSignature);
        }
        let count = method
            .parameters
            .checked_add(usize::from(method.instance && !constructor))
            .ok_or(Fault::InvalidSignature)?;
        let start = stack.len().checked_sub(count).ok_or(Fault::Stack)?;
        let mut operands = stack.split_off(start);
        if let Instruction::ConstrainedCall(ty, _) = instruction {
            if !method.instance
                || !operands
                    .first()
                    .and_then(|v| self.read_address(*v))
                    .is_some_and(|value| environment.constrained_type(ty, target, value))
            {
                return Err(Fault::UnsupportedCall(target));
            }
        }
        if constructor {
            if let Some(value) = environment.construct_value(target, &operands) {
                stack.push(value);
                return Ok(None);
            }
        }
        let object = if constructor {
            let object = self.allocate(Object::Instance {
                constructor: target,
                fields: BTreeMap::new(),
            })?;
            operands.insert(0, object);
            Some(object)
        } else {
            None
        };
        if matches!(
            instruction,
            Instruction::CallVirtual(_) | Instruction::ConstrainedCall(..)
        ) && operands.first() == Some(&Value::Null)
        {
            return Err(Fault::Reference);
        }
        let target = if matches!(instruction, Instruction::CallVirtual(_)) && target >> 24 == 6 {
            operands
                .first()
                .and_then(|v| self.constructor(*v))
                .map_or(target, |ctor| environment.virtual_target(ctor, target))
        } else {
            target
        };
        let object = match object {
            Some(Value::Reference(id))
                if target >> 24 == 6 && environment.record_constructor(target) =>
            {
                Some(Value::Record(Some(id)))
            }
            other => other,
        };
        Ok(Some(PreparedCall {
            target,
            operands,
            object,
            requires_result: method.returns_value || constructor,
        }))
    }

    pub(super) fn invoke_prepared<'image>(
        &mut self,
        environment: &mut impl Environment<'image>,
        call: PreparedCall,
        site: CallSite<'_>,
        next: usize,
        stack: &mut Vec<Value>,
    ) -> Result<usize, Fault> {
        match self.invoke(environment, call.target, &call.operands, site.depth + 1) {
            Err(Fault::Yield) => {
                if !self.pump.running || !site.can_suspend(call.requires_result) {
                    return Err(Fault::UnsupportedSuspension);
                }
                self.pump.frames.push(pump::Frame {
                    token: site.token,
                    offset: next,
                    stack: std::mem::take(stack),
                });
                Err(Fault::Yield)
            }
            Ok(result) => {
                if let Some(value) = result.or(call.object) {
                    stack.push(value);
                }
                Ok(next)
            }
            Err(error) => self.catch(
                environment,
                site.clauses,
                site.instruction_offset,
                error,
                stack,
            ),
        }
    }
}
#[test]
fn only_void_calls_without_exception_state_can_suspend() {
    let mut site = CallSite {
        token: 1,
        frame: 2,
        depth: 2,
        instruction_offset: 0,
        clauses: &[],
        returns_value: false,
        finally_resume: None,
    };
    assert!(site.can_suspend(false));
    site.frame = 1;
    assert!(!site.can_suspend(false));
    site.frame = 2;
    assert!(!site.can_suspend(true));
    site.returns_value = true;
    assert!(!site.can_suspend(false));
    site.returns_value = false;
    site.finally_resume = Some(0);
    assert!(!site.can_suspend(false));
}
