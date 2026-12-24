//! IL numeric stack operations. Preserve guest widths and unordered comparisons.
use super::{integer_branch, Fault, Instruction, Value};

fn operands(stack: &mut Vec<Value>) -> Result<(Value, Value), Fault> {
    let right = stack.pop().ok_or(Fault::Stack)?;
    let left = stack.pop().ok_or(Fault::Stack)?;
    Ok((left, right))
}

pub(crate) fn float(v: Value) -> Option<f64> {
    match v {
        Value::Float(bits) => Some(f64::from(f32::from_bits(bits))),
        Value::Double(bits) => Some(f64::from_bits(bits)),
        _ => None,
    }
}
pub(super) fn unary(stack: &mut Vec<Value>, instruction: Instruction) -> Result<(), Fault> {
    let input = stack.pop().ok_or(Fault::Stack)?;
    match instruction {
        Instruction::ConvertByte => {
            let value = match input {
                Value::Int(v) => v as u8,
                Value::Float(v) => f32::from_bits(v) as u8,
                Value::Double(v) => f64::from_bits(v) as u8,
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Int(i32::from(value)));
        }
        Instruction::Negate => {
            let value = match input {
                Value::Int(value) => Value::Int(value.wrapping_neg()),
                Value::Float(value) => Value::Float(value ^ (1 << 31)),
                Value::Double(value) => Value::Double(value ^ (1 << 63)),
                _ => return Err(Fault::Stack),
            };
            stack.push(value);
        }
        Instruction::ConvertUInt16 => {
            let n = match input {
                Value::Int(v) => v as u16,
                Value::Long(v) => v as u16,
                Value::Float(v) => f32::from_bits(v) as u16,
                Value::Double(v) => f64::from_bits(v) as u16,
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Int(i32::from(n)));
        }
        Instruction::ConvertUnsignedFloat => {
            let n = match input {
                Value::Int(v) => f64::from(v as u32),
                Value::Long(v) => v as u64 as f64,
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Double(n.to_bits()));
        }
        Instruction::ConvertDouble => {
            let value = match input {
                Value::Int(value) => f64::from(value).to_bits(),
                Value::Float(value) => f64::from(f32::from_bits(value)).to_bits(),
                Value::Double(value) => value,
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Double(value));
        }
        Instruction::ConvertFloat => {
            let value = match input {
                Value::Int(value) => (value as f32).to_bits(),
                Value::Float(value) => value,
                Value::Double(value) => (f64::from_bits(value) as f32).to_bits(),
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Float(value));
        }
        Instruction::ConvertLong => {
            let n = match input {
                Value::Int(x) => i64::from(x),
                Value::Long(x) => x,
                Value::Float(x) => f32::from_bits(x) as i64,
                Value::Double(x) => f64::from_bits(x) as i64,
                _ => return Err(Fault::Stack),
            };
            stack.push(Value::Long(n))
        }
        _ => return Err(Fault::Stack),
    }
    Ok(())
}

pub(super) fn compare(stack: &mut Vec<Value>, op: u8) -> Result<(), Fault> {
    let (left, right) = operands(stack)?;
    // Map ceq/cgt/cgt.un/clt/clt.un to their corresponding branch predicates.
    let predicate = match op {
        1 => 0,
        2 => 2,
        3 => 7,
        4 => 4,
        _ => 9,
    };
    let result = match numeric_branch(predicate, left, right) {
        Ok(value) => value,
        Err(Fault::Stack) if op == 1 => left == right,
        Err(Fault::Stack) if op == 3 && right == Value::Null => left != Value::Null,
        Err(error) => return Err(error),
    };
    stack.push(Value::Int(i32::from(result)));
    Ok(())
}
pub(super) fn branch(stack: &mut Vec<Value>, operation: u8) -> Result<bool, Fault> {
    let (left, right) = operands(stack)?;
    numeric_branch(operation, left, right)
}

fn numeric_branch(operation: u8, left: Value, right: Value) -> Result<bool, Fault> {
    let jump = match (left, right) {
        (Value::Int(a), Value::Int(b)) => integer_branch(operation, i64::from(a), i64::from(b))?,
        (Value::Long(a), Value::Long(b)) => integer_branch(operation, a, b)?,
        _ => {
            let (left, right) = float(left).zip(float(right)).ok_or(Fault::Stack)?;
            let unordered = left.is_nan() || right.is_nan();
            match operation {
                0 => left == right,
                1 => left >= right,
                2 => left > right,
                3 => left <= right,
                4 => left < right,
                5 => left != right,
                6 => unordered || left >= right,
                7 => unordered || left > right,
                8 => unordered || left <= right,
                9 => unordered || left < right,
                _ => return Err(Fault::InvalidBranch),
            }
        }
    };
    Ok(jump)
}
pub(super) fn arithmetic(stack: &mut Vec<Value>, operation: u8) -> Result<(), Fault> {
    let (left, right) = operands(stack)?;
    let result = match (left, right) {
        (Value::Long(l), Value::Long(r)) => Value::Long(match operation {
            0x58 => l.wrapping_add(r),
            0x59 => l.wrapping_sub(r),
            0x5a => l.wrapping_mul(r),
            _ => return Err(Fault::Stack),
        }),
        (Value::Int(l), Value::Int(r)) => Value::Int(match operation {
            0x62 => l.wrapping_shl(r as u32),
            0x63 => l.wrapping_shr(r as u32),
            0x64 => (l as u32).wrapping_shr(r as u32) as i32,
            0x58 => l.wrapping_add(r),
            0x59 => l.wrapping_sub(r),
            0x5a => l.wrapping_mul(r),
            0x5b => l.checked_div(r).ok_or(Fault::ManagedException)?,
            0x5c => (l as u32)
                .checked_div(r as u32)
                .ok_or(Fault::ManagedException)? as i32,
            0x5d => l.checked_rem(r).ok_or(Fault::ManagedException)?,
            0xd6 => l.checked_add(r).ok_or(Fault::ManagedException)?,
            0xd8 => l.checked_mul(r).ok_or(Fault::ManagedException)?,
            0xda => l.checked_sub(r).ok_or(Fault::ManagedException)?,
            0x5f => l & r,
            0x60 => l | r,
            0x61 => l ^ r,
            0x5e => (l as u32)
                .checked_rem(r as u32)
                .ok_or(Fault::ManagedException)? as i32,
            _ => return Err(Fault::Stack),
        }),
        (Value::Float(l), Value::Float(r)) => {
            let (l, r) = (f32::from_bits(l), f32::from_bits(r));
            Value::Float(float_operation(operation, l, r)?.to_bits())
        }
        (Value::Double(l), Value::Double(r)) => {
            let (l, r) = (f64::from_bits(l), f64::from_bits(r));
            Value::Double(float_operation(operation, l, r)?.to_bits())
        }
        _ => return Err(Fault::Stack),
    };
    stack.push(result);
    Ok(())
}
pub(super) fn convert_integer(
    stack: &mut Vec<Value>,
    instruction: Instruction,
) -> Result<(), Fault> {
    let value = match stack.pop().ok_or(Fault::Stack)? {
        Value::Int(value) => value,
        Value::Long(value) => value as i32,
        Value::ArrayAddress(array, index) => {
            stack.push(Value::ArrayAddress(array, index));
            return Ok(());
        }
        Value::Float(value) => f32::from_bits(value) as i32,
        Value::Double(value) => {
            // Use the signed minimum for unchecked overflow, including 2^31.
            // Rust's saturating cast would instead return i32::MAX.
            let n = f64::from_bits(value).trunc();
            if n >= 2147483648. || !n.is_finite() {
                i32::MIN
            } else {
                n as i32
            }
        }
        _ => return Err(Fault::Stack),
    };
    stack.push(Value::Int(
        if matches!(instruction, Instruction::ConvertShort) {
            value as i16 as i32
        } else {
            value
        },
    ));
    Ok(())
}
pub(super) fn convert_checked(stack: &mut Vec<Value>, op: u8) -> Result<(), Fault> {
    let value = match stack.pop().ok_or(Fault::Stack)? {
        Value::Long(value) if op == 0xd4 => value as f64,
        Value::Int(value) if op == 0x86 => f64::from(value as u32),
        Value::Int(value) => f64::from(value),
        Value::Float(bits) => f64::from(f32::from_bits(bits)).trunc(),
        Value::Double(bits) => f64::from_bits(bits).trunc(),
        _ => return Err(Fault::Stack),
    };
    let (min, max) = match op {
        0x86 | 0xb4 => (0.0, f64::from(u8::MAX)),
        0xb5 => (f64::from(i16::MIN), f64::from(i16::MAX)),
        0xb7 | 0xd4 => (f64::from(i32::MIN), f64::from(i32::MAX)),
        _ => return Err(Fault::Stack),
    };
    if !(min..=max).contains(&value) {
        return Err(Fault::ManagedException);
    }
    stack.push(Value::Int(value as i32));
    Ok(())
}

// Keep f32 arithmetic at native precision, including division and remainder.
fn float_operation<T>(op: u8, l: T, r: T) -> Result<T, Fault>
where
    T: std::ops::Add<Output = T>
        + std::ops::Sub<Output = T>
        + std::ops::Mul<Output = T>
        + std::ops::Div<Output = T>
        + std::ops::Rem<Output = T>,
{
    Ok(match op {
        0x58 => l + r,
        0x59 => l - r,
        0x5a => l * r,
        0x5b => l / r,
        0x5d => l % r,
        _ => return Err(Fault::Stack),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Double, Float, Int, Long, Null, Reference};

    #[test]
    fn comparisons_respect_width_signedness_and_unordered_operands() {
        for (a, b, expected) in [
            (Int(-1), Int(0), [0, 0, 1, 1, 0]),
            (Long(1 << 40), Long(1), [0, 1, 1, 0, 0]),
            (Float(f32::NAN.to_bits()), Double(0), [0, 0, 1, 0, 1]),
            (Float(0), Double(f64::NAN.to_bits()), [0, 0, 1, 0, 1]),
            (Double((-0.0f64).to_bits()), Float(0), [1, 0, 0, 0, 0]),
        ] {
            for (op, result) in (1..=5).zip(expected) {
                let mut stack = vec![Null, a, b];
                compare(&mut stack, op).unwrap();
                assert_eq!(stack, [Null, Int(result)]);
            }
        }
    }

    #[test]
    fn reference_comparisons_require_valid_operands() {
        let mut stack = vec![Reference(1), Null];
        compare(&mut stack, 3).unwrap();
        assert_eq!(stack, [Int(1)]);
        assert_eq!(compare(&mut vec![Null], 3), Err(Fault::Stack));
        assert_eq!(
            compare(&mut vec![Reference(1), Reference(2)], 2),
            Err(Fault::Stack)
        );
    }

    #[test]
    fn addition_wraps_but_integer_division_can_raise_a_managed_exception() {
        let mut stack = vec![Int(i32::MAX), Int(1)];
        arithmetic(&mut stack, 0x58).unwrap();
        assert_eq!(stack, [Int(i32::MIN)]);
        for divisor in [-1, 0] {
            assert_eq!(
                arithmetic(&mut vec![Int(i32::MIN), Int(divisor)], 0x5b),
                Err(Fault::ManagedException)
            );
        }
    }
}
