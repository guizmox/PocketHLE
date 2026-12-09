//! Legacy CRT floating-point conversion with the 12-byte little-endian
//! _LDBL12 layout: 80 significand bits followed by sign and biased exponent.
use super::{decimal_prefix, read_cstr_string, CallCtx, DispatchOutcome, KernelError, Prot};
use crate::guest_memory::access;
use num_bigint_dig::BigUint;
use num_traits::{Pow, ToPrimitive};

const EXPONENT_BIAS: i32 = 16383;
const SIGNIFICAND_BITS: u32 = 80;
const INTEGER_BIT: u128 = 1 << (SIGNIFICAND_BITS - 1);
const DOUBLE_FRACTION_BITS: u32 = 52;

pub(super) fn parse(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let output = ctx.arg_u32(0)?;
    let endptr = ctx.arg_u32(1)?;
    let source = ctx.arg_u32(2)?;
    if !access(ctx, output, 12, Prot::WRITE)?
        || !access(ctx, source, 1, Prot::READ)?
        || !access(ctx, endptr, 4, Prot::WRITE)?
    {
        return Ok(DispatchOutcome::ReturnedR0(4));
    }
    let input = read_cstr_string(ctx, source, 4096)?;
    let (significand, exponent, consumed, status) = match decimal_prefix(&input) {
        Some((number, consumed)) => {
            let (significand, exponent, status) = from_decimal(number);
            (significand, exponent, consumed, status)
        }
        None => (0, 0, 0, 4),
    };
    let mut bytes = [0; 12];
    bytes[..10].copy_from_slice(&significand.to_le_bytes()[..10]);
    bytes[10..].copy_from_slice(&exponent.to_le_bytes());
    ctx.cpu.write_mem(output, &bytes)?;
    ctx.cpu.write_mem(
        endptr,
        &source.saturating_add(consumed as u32).to_le_bytes(),
    )?;
    Ok(DispatchOutcome::ReturnedR0(status))
}

fn from_decimal(number: &str) -> (u128, u16, u32) {
    let sign = if number.starts_with('-') { 0x8000 } else { 0 };
    let unsigned = number.trim_start_matches(['-', '+']);
    let (mantissa, decimal_exponent) =
        unsigned
            .split_once(['e', 'E', 'd', 'D'])
            .map_or((unsigned, 0), |(mantissa, exponent)| {
                let bound = if exponent.starts_with('-') {
                    -10000
                } else {
                    10000
                };
                (
                    mantissa,
                    exponent
                        .parse::<i32>()
                        .unwrap_or(bound)
                        .clamp(-10000, 10000),
                )
            });
    let decimal_places = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
    let digits: Vec<_> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let significant = digits
        .iter()
        .position(|&b| b != b'0')
        .map_or(&[][..], |i| &digits[i..]);
    if significant.is_empty() {
        return (0, sign, 0);
    }

    let scale = decimal_exponent - decimal_places as i32;
    // The full extended range fits between 10^-5000 and 10^5000.
    // Avoid constructing powers of ten for obviously out-of-range numbers.
    match scale + significant.len() as i32 {
        5001.. => return (INTEGER_BIT, sign | 0x7fff, 2),
        ..=-5000 => return (0, sign, 1),
        _ => {}
    }
    let mut numerator =
        BigUint::parse_bytes(significant, 10).expect("decimal prefix contains only digits");
    let mut denominator = BigUint::from(1u8);
    let factor = BigUint::from(10u8).pow(scale.unsigned_abs());
    if scale < 0 {
        denominator = factor;
    } else {
        numerator *= factor;
    }

    let mut exponent = numerator.bits() as i32 - denominator.bits() as i32;
    let below_power = if exponent >= 0 {
        numerator < (&denominator << exponent as usize)
    } else {
        (&numerator << (-exponent) as usize) < denominator
    };
    exponent -= i32::from(below_power);
    let min_exponent = 1 - EXPONENT_BIAS;
    let shift = SIGNIFICAND_BITS as i32 - 1 - exponent.max(min_exponent);
    if shift >= 0 {
        numerator <<= shift as usize;
    } else {
        denominator <<= (-shift) as usize;
    }
    let mut significand = (&numerator / &denominator)
        .to_u128()
        .expect("bounded significand");
    let twice_remainder = (numerator % &denominator) << 1usize;
    if twice_remainder > denominator || (twice_remainder == denominator && significand & 1 != 0) {
        significand += 1;
    }
    if significand == INTEGER_BIT << 1 {
        significand >>= 1;
        exponent += 1;
    }
    if exponent > EXPONENT_BIAS {
        return (INTEGER_BIT, sign | 0x7fff, 2);
    }
    if significand == 0 {
        return (0, sign, 1);
    }
    let biased = if significand < INTEGER_BIT {
        0
    } else {
        exponent.max(min_exponent) + EXPONENT_BIAS
    };
    (significand, sign | biased as u16, 0)
}

pub(super) fn to_double(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let source = ctx.arg_u32(0)?;
    let destination = ctx.arg_u32(1)?;
    if !access(ctx, source, 12, Prot::READ)? || !access(ctx, destination, 8, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(2));
    }

    let bytes = ctx.cpu.read_mem(source, 12)?;
    let mut mantissa = [0; 16];
    mantissa[..10].copy_from_slice(&bytes[..10]);
    let significand = u128::from_le_bytes(mantissa);
    let exponent = u16::from_le_bytes([bytes[10], bytes[11]]);
    let (bits, status) = double_bits(significand, exponent);
    ctx.cpu.write_mem(destination, &bits.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(status))
}

fn double_bits(significand: u128, exponent: u16) -> (u64, u32) {
    let sign = u64::from(exponent & 0x8000) << 48;
    let encoded = exponent & 0x7fff;
    const DOUBLE_BIAS: i32 = 1023;
    const DOUBLE_MIN: i32 = 1 - DOUBLE_BIAS;
    const DOUBLE_INTEGER: u128 = 1 << DOUBLE_FRACTION_BITS;
    const DOUBLE_INF: u64 = 0x7ff0_0000_0000_0000;
    if encoded == 0x7fff {
        let payload = if significand & (INTEGER_BIT - 1) != 0 {
            1 << 51
        } else {
            0
        };
        return (sign | DOUBLE_INF | payload, u32::from(payload == 0));
    }
    if significand == 0 {
        return (sign, 0);
    }
    let top = significand.ilog2();
    let mut exponent =
        encoded.max(1) as i32 - EXPONENT_BIAS + top as i32 - (SIGNIFICAND_BITS as i32 - 1);
    let shift = top as i32 - DOUBLE_FRACTION_BITS as i32 + (DOUBLE_MIN - exponent).max(0);
    let mut fraction = match shift {
        ..=0 => significand << (-shift) as u32,
        128.. => 0,
        _ => {
            let rounded = significand >> shift;
            let lost = significand & ((1u128 << shift) - 1);
            let half = 1u128 << (shift - 1);
            rounded + u128::from(lost > half || (lost == half && rounded & 1 != 0))
        }
    };
    if fraction >= DOUBLE_INTEGER << 1 {
        fraction >>= 1;
        exponent += 1;
    }
    if exponent > DOUBLE_BIAS {
        return (sign | DOUBLE_INF, 1);
    }
    if fraction < DOUBLE_INTEGER {
        return (sign | fraction as u64, 2);
    }
    let biased = (exponent.max(DOUBLE_MIN) + DOUBLE_BIAS) as u64;
    (
        sign | (biased << DOUBLE_FRACTION_BITS) | (fraction - DOUBLE_INTEGER) as u64,
        0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_decimal_preserves_precision_until_conversion_to_double() {
        assert_eq!(
            from_decimal("-2.5"),
            (INTEGER_BIT | (INTEGER_BIT >> 2), 0xc000, 0)
        );
        for (decimal, expected) in [
            ("-0", -0.0),
            ("0.1", 0.1),
            ("-2.5", -2.5),
            ("125d-2", 1.25),
            ("2.2250738585072014e-308", f64::MIN_POSITIVE),
            ("4.9406564584124654e-324", f64::from_bits(1)),
            ("1.7976931348623157e308", f64::MAX),
        ] {
            let (significand, exponent, status) = from_decimal(decimal);
            assert_eq!(status, 0, "{decimal}");
            assert_eq!(
                double_bits(significand, exponent).0,
                expected.to_bits(),
                "{decimal}"
            );
        }
        let (significand, exponent, status) = from_decimal("1e400");
        assert_eq!(status, 0);
        assert_eq!(
            double_bits(significand, exponent),
            (f64::INFINITY.to_bits(), 1)
        );
        assert_eq!(from_decimal("1e-5001").2, 1);
        assert_eq!(from_decimal("1e5001").2, 2);
    }
}
