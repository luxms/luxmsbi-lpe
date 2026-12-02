//! Runtime StringNumericLiteral conversion, independent of source parsing.

pub(crate) fn from_string(source: &str) -> f64 {
    let source = source.trim_matches(crate::builtins::js_space);
    if source.is_empty() {
        return 0.0;
    }
    match source {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = source.strip_prefix(prefix) {
            return from_radix(digits, radix);
        }
    }
    // Rust's decimal parser also accepts non-JS spellings such as "inf".
    // Restrict its alphabet, then let it validate decimal/exponent structure.
    if source
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        source.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn from_radix(digits: &str, radix: u8) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let digit_bits = radix.trailing_zeros();
    let mut bits = 0u32;
    let mut mantissa = 0u64;
    let mut round = false;
    let mut sticky = false;
    for byte in digits.bytes() {
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => return f64::NAN,
        };
        if digit >= radix {
            return f64::NAN;
        }
        if (bits == 0 && digit == 0) || bits > 1024 {
            // Even an overflowing value must still validate its trailing digits.
            continue;
        }
        let width = if bits == 0 {
            u8::BITS - digit.leading_zeros()
        } else {
            digit_bits
        };
        for shift in (0..width).rev() {
            let bit = (digit >> shift) & 1;
            bits += 1;
            match bits {
                1..=53 => mantissa = (mantissa << 1) | u64::from(bit),
                54 => round = bit != 0,
                _ => sticky |= bit != 0,
            }
        }
    }
    if bits <= 53 {
        return mantissa as f64;
    }
    if bits > 1024 {
        return f64::INFINITY;
    }
    // Keep 53 significant bits and round once, ties to even. Repeated floating
    // multiply/add would lose low bits before the last radix digit is seen.
    if round && (sticky || mantissa & 1 != 0) {
        mantissa += 1;
    }
    let scale = f64::from_bits(u64::from(1023 + bits - 53) << 52);
    mantissa as f64 * scale
}
