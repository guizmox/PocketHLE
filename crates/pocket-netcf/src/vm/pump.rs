//! Cooperative suspension at Application.DoEvents. The entry stack stays
//! separate from host callbacks, which have their own frames and budgets.
use super::{Environment, Fault, Machine, Value};

#[derive(Default)]
pub(super) struct Pump {
    pub(super) running: bool,
    pub(super) frames: Vec<Frame>,
    locals: Vec<[Value; 256]>,
    arguments: Vec<Vec<Value>>,
}
pub(super) struct Frame {
    pub(super) token: u32,
    pub(super) offset: usize,
    pub(super) stack: Vec<Value>,
}
impl Pump {
    pub(super) fn roots(&self, pending: &mut Vec<Value>) {
        pending.extend(
            self.locals
                .iter()
                .flatten()
                .chain(self.arguments.iter().flatten())
                .chain(self.frames.iter().flat_map(|f| &f.stack))
                .copied()
                .filter(|v| *v != Value::Null),
        );
    }
}
impl Machine {
    pub(crate) fn suspended(&self) -> bool {
        !self.pump.frames.is_empty()
    }
    pub(crate) fn stop_pump(&mut self) {
        self.pump = Pump::default();
    }
    pub(super) fn park(
        &mut self,
        result: Result<Option<Value>, Fault>,
    ) -> Result<Option<Value>, Fault> {
        self.pump.running = false;
        if result == Err(Fault::Yield)
            && self.pump.frames.len() == self.locals.len()
            && self.suspended()
        {
            self.pump.locals = std::mem::take(&mut self.locals);
            self.pump.arguments = std::mem::take(&mut self.arguments);
            return Ok(None);
        }
        self.locals.clear();
        self.arguments.clear();
        self.stop_pump();
        match result {
            Err(Fault::Yield) => Err(Fault::UnsupportedSuspension),
            other => other,
        }
    }
    pub(crate) fn resume<'image>(
        &mut self,
        env: &mut impl Environment<'image>,
        budget: usize,
    ) -> Result<(), Fault> {
        if !self.suspended() {
            return Ok(());
        }
        self.reset_budget(budget);
        self.locals = std::mem::take(&mut self.pump.locals);
        self.arguments = std::mem::take(&mut self.pump.arguments);
        self.pump.running = true;
        // Frames are saved during unwind, innermost first. Only ordinary
        // void calls can suspend, so no return operand needs reconstruction.
        let mut callers = std::mem::take(&mut self.pump.frames).into_iter();
        let result = (|| {
            for frame in callers.by_ref() {
                let body = env
                    .body(frame.token)
                    .ok_or(Fault::MissingMethod(frame.token))?;
                let depth = self.locals.len().checked_sub(1).ok_or(Fault::Stack)?;
                self.execute(env, body, depth, false, frame)?;
                self.locals.pop();
                self.arguments.pop();
            }
            Ok(None)
        })();
        self.pump.frames.extend(callers);
        self.park(result).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Signature;
    struct Program;
    impl Environment<'static> for Program {
        fn takes_arguments(&self) -> bool {
            true
        }
        fn signature(&self, token: u32) -> Option<Signature> {
            Some(Signature {
                parameters: usize::from(matches!(token, 1 | 4)),
                instance: false,
                returns_value: token == 4,
            })
        }
        fn body(&self, token: u32) -> Option<&'static [u8]> {
            match token {
                // Preserve the argument array on the stack across two nested yields.
                1 => Some(&[0x02, 0x28, 2, 0, 0, 0, 0x8e, 0x26, 0x2a]),
                2 => Some(&[0x28, 3, 0, 0, 0, 0x28, 3, 0, 0, 0, 0x2a]),
                4 => Some(&[0x28, 2, 0, 0, 0, 0x16, 0x2a]),
                _ => None,
            }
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
            assert_eq!(token, 3);
            Err(Fault::Yield)
        }
    }
    #[test]
    fn unsupported_caller_drops_the_entire_suspended_stack() {
        let mut m = Machine::new(32);
        assert_eq!(m.run(&mut Program, 4), Err(Fault::UnsupportedSuspension));
        assert!(!m.suspended());
        m.collect([], |_, _| {});
        assert_eq!(m.object_count(), 0);
        m.run(&mut Program, 1).unwrap();
        assert!(m.suspended());
    }
    #[test]
    fn nested_pump_preserves_frames_roots_and_budgets() {
        let mut m = Machine::new(32);
        m.run(&mut Program, 1).unwrap();
        for _ in 0..2 {
            assert!(m.suspended());
            assert!(m.checkpoint().is_err());
            m.collect([], |_, _| {});
            assert_eq!(m.object_count(), 1);
            m.resume(&mut Program, 32).unwrap();
        }
        assert!(!m.suspended());
        m.collect([], |_, _| {});
        assert_eq!(m.object_count(), 0);
        m.run(&mut Program, 1).unwrap();
        assert_eq!(m.resume(&mut Program, 0), Err(Fault::Budget));
        assert!(!m.suspended());
    }

    #[test]
    fn stopping_a_parked_loop_drops_its_roots_and_prevents_reentry() {
        let mut m = Machine::new(32);
        m.run(&mut Program, 1).unwrap();
        assert!(m.suspended());
        m.stop_pump();
        m.resume(&mut Program, 0).unwrap();
        m.collect([], |_, _| {});
        assert_eq!(m.object_count(), 0);
        assert!(!m.suspended());
    }
}
