//! Decode scanf directives and numeric fields without accessing guest memory.
//! An unsuccessful integer scan can consume a sign. A failed float leaves
//! the cursor unchanged. EOF records a probe, independently of consumption.
pub(super) struct Directive {
    pub conv: u8,
    pub suppress: bool,
    pub width: usize,
    pub short_form: bool,
    pub long_count: u32,
    pub wide_dest: bool,
}
pub(super) fn directive(f: &[u8], mut fi: usize, wide_input: bool) -> Option<(Directive, usize)> {
    // `*` suppresses the assignment: the conversion still happens
    // and still has to succeed, it just consumes no argument.
    let suppress = *f.get(fi)? == b'*';
    if suppress {
        fi += 1;
    }

    // Field width.
    let mut width = 0usize;
    while fi < f.len() && f[fi].is_ascii_digit() {
        width = width
            .saturating_mul(10)
            .saturating_add((f[fi] - b'0') as usize);
        fi += 1;
    }
    let width = if width == 0 { usize::MAX } else { width };

    // Length modifiers. `ll` (and the MSVC `I64`) widen to 64 bits;
    // `h` narrows to 16. `l` on a float means `double`.
    let mut short_form = false;
    let mut long_count = 0u32;
    loop {
        match f.get(fi) {
            Some(b'h') => {
                short_form = true;
                fi += 1;
            }
            Some(b'l') | Some(b'L') => {
                long_count += 1;
                fi += 1;
            }
            Some(b'I') if f[fi..].starts_with(b"I64") => {
                long_count = 2;
                fi += 3;
            }
            _ => break,
        }
    }
    let conv = *f.get(fi)?;
    fi += 1;
    let wide_dest = if short_form {
        false
    } else if long_count != 0 {
        true
    } else if matches!(conv, b'S' | b'C') {
        !wide_input
    } else {
        wide_input
    };
    let conv = match conv {
        b'S' => b's',
        b'C' => b'c',
        other => other,
    };
    Some((
        Directive {
            conv,
            suppress,
            width,
            short_form,
            long_count,
            wide_dest,
        },
        fi,
    ))
}

pub(super) struct Number<T> {
    pub value: Option<T>,
    pub next: usize,
    pub eof: bool,
}

pub(super) fn integer(src: &[u8], mut si: usize, width: usize, conv: u8) -> Number<i64> {
    let start = si;
    let mut neg = false;
    if si < src.len() && (src[si] == b'+' || src[si] == b'-') {
        neg = src[si] == b'-';
        si += 1;
    }
    // `%i` sniffs the base from the prefix; `%x` accepts an
    // optional `0x`; the rest are fixed.
    let mut radix: u32 = match conv {
        b'x' | b'X' | b'p' => 16,
        b'o' => 8,
        b'i' => 0,
        _ => 10,
    };
    if (radix == 16 || radix == 0)
        && src.len() > si + 1
        && src[si] == b'0'
        && (src[si + 1] | 0x20) == b'x'
    {
        si += 2;
        radix = 16;
    } else if radix == 0 {
        radix = if src.get(si) == Some(&b'0') { 8 } else { 10 };
    }
    let digits_from = si;
    let limit = start.saturating_add(width);
    let mut acc: i64 = 0;
    let mut any = false;
    while si < src.len() && si < limit {
        let Some(d) = (src[si] as char).to_digit(radix) else {
            break;
        };
        acc = acc.wrapping_mul(radix as i64).wrapping_add(d as i64);
        any = true;
        si += 1;
    }
    let eof = si == src.len() && si < limit;
    if !any {
        // A lone `0x` with no hex digits still yields the 0.
        if radix == 16 && digits_from > start && digits_from - start >= 2 {
            si = digits_from - 1;
            acc = 0;
        } else {
            return Number {
                value: None,
                next: si,
                eof,
            };
        }
    }
    if neg {
        acc = acc.wrapping_neg();
    }
    Number {
        value: Some(acc),
        next: si,
        eof,
    }
}
pub(super) fn float(src: &[u8], si: usize, width: usize) -> Number<f64> {
    let start = si;
    let limit = start.saturating_add(width);
    let mut end = si;
    if end < src.len() && (src[end] == b'+' || src[end] == b'-') {
        end += 1;
    }
    while end < src.len() && end < limit && src[end].is_ascii_digit() {
        end += 1;
    }
    if end < src.len() && end < limit && src[end] == b'.' {
        end += 1;
        while end < src.len() && end < limit && src[end].is_ascii_digit() {
            end += 1;
        }
    }
    // Only accept an exponent if it actually has digits, so
    // "1e" parses as 1.0 and leaves the 'e' unread.
    if end < src.len() && end < limit && (src[end] | 0x20) == b'e' {
        let mut probe = end + 1;
        if probe < limit && probe < src.len() && (src[probe] == b'+' || src[probe] == b'-') {
            probe += 1;
        }
        if probe < limit && probe < src.len() && src[probe].is_ascii_digit() {
            while probe < src.len() && probe < limit && src[probe].is_ascii_digit() {
                probe += 1;
            }
            end = probe;
        }
    }
    let eof = end == src.len() && end < limit;
    let text = std::str::from_utf8(&src[start..end]).unwrap_or("");
    let value = text.parse::<f64>().ok();
    Number {
        next: if value.is_some() { end } else { start },
        value,
        eof,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lengths_and_destination_follow_ce_rules() {
        for (fmt, wide, expected) in [
            ("S", true, false),
            ("C", false, true),
            ("hs", true, false),
            ("ls", false, true),
            ("s", true, true),
        ] {
            let (spec, next) = directive(fmt.as_bytes(), 0, wide).unwrap();
            assert_eq!(next, fmt.len());
            assert_eq!(spec.wide_dest, expected);
        }
        let (spec, next) = directive(b"*12I64d!", 0, false).unwrap();
        assert!(spec.suppress);
        assert_eq!((next, spec.width, spec.long_count), (7, 12, 2));
        assert!(directive(b"*12I64", 0, false).is_none());
    }
    #[test]
    fn oversized_width_cannot_wrap_to_a_shorter_field() {
        let (spec, _) = directive(b"9999999999999999999999999999d", 0, false).unwrap();
        assert_eq!(spec.width, usize::MAX);
    }
    #[test]
    fn integer_prefix_sign_and_eof_are_independent() {
        for (input, width, value, next, eof) in [
            ("0x", 9, Some(0), 1, true),
            ("-!", 9, None, 1, false),
            ("075", 3, Some(61), 3, false),
            ("-0x10", 9, Some(-16), 5, true),
            ("08", 9, Some(0), 1, false),
        ] {
            let got = integer(input.as_bytes(), 0, width, b'i');
            assert_eq!(
                (got.value, got.next, got.eof),
                (value, next, eof),
                "{input}"
            );
        }
    }
    #[test]
    fn partial_exponents_stay_available_to_the_next_conversion() {
        for (input, width, value, next, eof) in [
            ("1e+", 9, Some(1.0), 1, false),
            ("1e+2", 2, Some(1.0), 1, false),
            ("1e-2", 3, Some(1.0), 1, false),
            ("1e+2", 3, Some(1.0), 1, false),
            ("1e+2", 9, Some(100.0), 4, true),
            ("-.x", 9, None, 0, false),
        ] {
            let got = float(input.as_bytes(), 0, width);
            assert_eq!(
                (got.value, got.next, got.eof),
                (value, next, eof),
                "{input}"
            );
        }
    }
}
