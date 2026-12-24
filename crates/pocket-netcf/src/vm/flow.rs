//! Branch displacements are relative to the next instruction, including
//! the entire jump table for switch. A finally handler resumes at that target.
use super::{ExceptionClause, Fault, Value};

pub(super) fn target(offset: usize, delta: i32) -> Result<usize, Fault> {
    offset
        .checked_add_signed(delta as isize)
        .ok_or(Fault::InvalidBranch)
}

pub(super) fn leave(
    clauses: &[ExceptionClause],
    instruction_offset: usize,
    offset: usize,
    delta: i32,
    finally_resume: &mut Option<usize>,
) -> Result<usize, Fault> {
    let destination = target(offset, delta)?;
    let finally = clauses.iter().find(|clause| {
        clause.flags == 2
            && instruction_offset >= clause.try_start
            && instruction_offset < clause.try_end
            && !(clause.try_start..clause.try_end).contains(&destination)
    });
    if let Some(clause) = finally {
        *finally_resume = Some(destination);
        return Ok(clause.handler_start);
    }
    Ok(destination)
}
pub(super) fn switch(
    body: &[u8],
    table: usize,
    count: usize,
    offset: usize,
    stack: &mut Vec<Value>,
) -> Result<usize, Fault> {
    let Some(Value::Int(index)) = stack.pop() else {
        return Err(Fault::Stack);
    };
    let index = index as usize;
    if index >= count {
        return Ok(offset);
    }
    let entry = index
        .checked_mul(4)
        .and_then(|n| table.checked_add(n))
        .ok_or(Fault::InvalidBranch)?;
    let bytes = body
        .get(entry..)
        .and_then(|b| b.first_chunk::<4>())
        .ok_or(Fault::InvalidBranch)?;
    target(offset, i32::from_le_bytes(*bytes))
}
pub(super) fn truth(value: Value) -> Result<bool, Fault> {
    let truth = match value {
        Value::Int(value) => value != 0,
        Value::Long(value) => value != 0,
        Value::Null => false,
        Value::Reference(_)
        | Value::ArrayAddress(..)
        | Value::Sensor
        | Value::HostString(_)
        | Value::StringToken(_) => true,
        _ => return Err(Fault::Stack),
    };
    Ok(truth)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_falls_through_outside_table_and_rejects_truncation() {
        let body = (-4i32).to_le_bytes();
        for (index, answer) in [(-1, 8), (0, 4), (1, 8)] {
            assert_eq!(
                switch(&body, 0, 1, 8, &mut vec![Value::Int(index)]),
                Ok(answer)
            );
        }
        assert_eq!(
            switch(&body[..3], 0, 1, 8, &mut vec![Value::Int(0)]),
            Err(Fault::InvalidBranch)
        );
        assert_eq!(target(0, -1), Err(Fault::InvalidBranch));
    }
    #[test]
    fn finally_runs_only_on_exit_from_protected_range() {
        let clauses = [ExceptionClause {
            flags: 2,
            try_start: 2,
            try_end: 8,
            handler_start: 10,
            handler_end: 12,
            exception: 0,
        }];
        let mut resume = None;
        assert_eq!(leave(&clauses, 3, 5, 2, &mut resume), Ok(7));
        assert_eq!(resume, None);
        assert_eq!(leave(&clauses, 3, 5, 3, &mut resume), Ok(10));
        assert_eq!(resume, Some(8));
    }
}
