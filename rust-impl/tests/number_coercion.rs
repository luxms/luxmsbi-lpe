use lpe::{Runtime, Value};

fn number(runtime: &Runtime, text: impl Into<String>) -> f64 {
    runtime.to_number(&Value::String(text.into()))
}

#[test]
fn radix_strings_match_integer_rounding_through_u128() {
    let runtime = Runtime::new();
    let mut integers = vec![0, u64::MAX as u128, u128::MAX];
    for bit in 0..128 {
        let value = 1u128 << bit;
        for offset in 0..=3 {
            integers.push(value.saturating_add(offset));
            integers.push(value.saturating_sub(offset));
        }
    }
    for value in integers {
        for text in [
            format!("0x{value:x}"),
            format!("0X{value:X}"),
            format!("0b{value:b}"),
            format!("0o{value:o}"),
        ] {
            assert_eq!(
                number(&runtime, &text).to_bits(),
                (value as f64).to_bits(),
                "{text}"
            );
        }
    }
}

#[test]
fn wide_radix_rounds_once_with_guard_sticky_and_even_ties() {
    let runtime = Runtime::new();
    for exponent in [2, 11, 75, 204, 971] {
        for mantissa in [1u64 << 52, (1u64 << 52) + 1, (1u64 << 53) - 1] {
            let exact_bits = ((1075 + exponent as u64) << 52) | (mantissa - (1 << 52));
            for (tail, increment) in [
                (format!("0{}", "1".repeat(exponent - 1)), false),
                (format!("1{}", "0".repeat(exponent - 1)), mantissa & 1 != 0),
                (format!("1{}1", "0".repeat(exponent - 2)), true),
            ] {
                let text = format!("0b{mantissa:b}{tail}");
                assert_eq!(
                    number(&runtime, &text).to_bits(),
                    exact_bits + u64::from(increment),
                    "exponent={exponent}, mantissa={mantissa}, tail={tail}"
                );
            }
        }
    }
}

#[test]
fn radix_overflow_is_infinity_but_invalid_suffixes_are_nan() {
    let runtime = Runtime::new();
    for text in [
        format!("0b1{}", "0".repeat(1024)),
        format!("0x1{}", "0".repeat(256)),
        format!("0o2{}", "0".repeat(341)),
        format!("0x{}", "f".repeat(16_384)),
    ] {
        assert_eq!(number(&runtime, &text), f64::INFINITY);
        assert!(number(&runtime, format!("{text}z")).is_nan());
    }
    assert_eq!(
        number(&runtime, format!("0b1{}", "0".repeat(1023))).to_bits(),
        0x7fe0000000000000
    );
    assert_eq!(
        number(&runtime, format!("0x{}", "0".repeat(16_384))).to_bits(),
        0
    );
    assert_eq!(number(&runtime, format!("0x{}7", "0".repeat(16_384))), 7.0);
}

#[test]
fn decimal_grammar_preserves_zero_and_rejects_rust_only_spellings() {
    let runtime = Runtime::new();
    for (text, expected) in [
        ("", 0.0),
        ("0", 0.0),
        ("-0", -0.0),
        ("-.0", -0.0),
        ("-1e-9999", -0.0),
        ("+00042", 42.0),
        (".125", 0.125),
        ("1.e2", 100.0),
        ("+1E-2", 0.01),
        ("5e-324", f64::from_bits(1)),
        ("2e-324", 0.0),
        ("-2e-324", -0.0),
        ("2.2250738585072014e-308", f64::MIN_POSITIVE),
        ("1e309", f64::INFINITY),
        ("Infinity", f64::INFINITY),
        ("+Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
    ] {
        assert_eq!(
            number(&runtime, text).to_bits(),
            expected.to_bits(),
            "{text}"
        );
    }
    for text in [
        "inf",
        "Inf",
        "INF",
        "+inf",
        "-inf",
        "infinity",
        "NaN",
        "+NaN",
        "-NaN",
        "+",
        "-",
        ".",
        "e1",
        "1e",
        "1e+",
        "--1",
        "1 0",
        "1_0",
        "1n",
        "0x",
        "0b",
        "0o",
        "0x+1",
        "0b+1",
        "0o+1",
        "-0x1",
        "+0x1",
        "0b2",
        "0o8",
        "0x1p0",
        "0x1.1",
        "0xffffffffffffffffffffz",
        "\u{ff11}",
        "1\0",
    ] {
        assert!(number(&runtime, text).is_nan(), "{text:?}");
    }
}

#[test]
fn numeric_trimming_uses_ecmascript_whitespace() {
    let runtime = Runtime::new();
    for space in [
        "\t", "\n", "\u{b}", "\u{c}", "\r", " ", "\u{a0}", "\u{1680}", "\u{2000}", "\u{2001}",
        "\u{2002}", "\u{2003}", "\u{2004}", "\u{2005}", "\u{2006}", "\u{2007}", "\u{2008}",
        "\u{2009}", "\u{200a}", "\u{2028}", "\u{2029}", "\u{202f}", "\u{205f}", "\u{3000}",
        "\u{feff}",
    ] {
        assert_eq!(number(&runtime, format!("{space}42{space}")), 42.0);
        assert_eq!(number(&runtime, format!("{space}0x2a{space}")), 42.0);
        assert_eq!(number(&runtime, space).to_bits(), 0);
    }
    for space in ["\u{85}", "\u{180e}", "\u{200b}", "\0", "\u{1f600}"] {
        assert!(number(&runtime, format!("{space}42")).is_nan());
        assert!(number(&runtime, format!("42{space}")).is_nan());
    }
}

#[test]
fn numeric_strings_use_the_same_conversion_in_runtime_equality() {
    let runtime = Runtime::new();
    let expected = Value::Number(18_446_744_073_709_551_616.0);
    assert!(runtime.equal(
        &expected,
        &Value::String("0x10000000000000000".into()),
        false
    ));
    assert!(runtime.equal(
        &Value::Number(1.0),
        &Value::String("\u{feff}1".into()),
        false
    ));
    assert!(!runtime.equal(&Value::Number(1.0), &Value::String("\u{85}1".into()), false));
    assert!(!runtime.equal(
        &Value::Number(f64::INFINITY),
        &Value::String("inf".into()),
        false
    ));
}
