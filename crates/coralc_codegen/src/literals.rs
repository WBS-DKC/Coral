//! Parsing and rendering of MonoMIR constant text, shared by every backend.
//!
//! MonoMIR carries constants as source text (`Operand::Constant`); each backend
//! re-reads the text against the type of the use site and materializes the
//! value in its own IR. Keeping the textual decoding here guarantees that all
//! backends accept exactly the same literals, which the dual-backend
//! differential tests rely on (design §11.2).

use crate::CodegenError;
use coralc_mir::Operand;
use coralc_typeck::Ty;

/// Renders an operand as text for diagnostics: the literal or function name it
/// carries, or `<place>` for registers, which have no source spelling in MIR.
#[must_use]
pub fn constant_text(operand: &Operand) -> String {
    match operand {
        Operand::Constant(text) => text.clone(),
        Operand::FnRef(name) => name.clone(),
        Operand::Copy(_) | Operand::Move(_) => "<place>".to_owned(),
    }
}

/// Numeric literal suffixes written by the MIR builder.
const SUFFIXES: [&str; 15] = [
    "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f16",
    "f32", "f64",
];

/// Decodes a string or raw-string literal spelling into its UTF-8 bytes.
///
/// # Errors
///
/// Returns [`CodegenError::InvalidConstant`] when the text is not a complete
/// string literal or carries an unsupported escape.
pub fn string_bytes(instance: &str, text: &str) -> Result<Vec<u8>, CodegenError> {
    if let Some(bytes) = raw_string_bytes(text) {
        return Ok(bytes);
    }
    let invalid = || invalid_constant(instance, text, &Ty::Str);
    let inner = text
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or_else(invalid)?;
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            let mut buffer = [0u8; 4];
            bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        match chars.next().ok_or_else(invalid)? {
            'n' => bytes.push(b'\n'),
            't' => bytes.push(b'\t'),
            'r' => bytes.push(b'\r'),
            '0' => bytes.push(0),
            '\\' => bytes.push(b'\\'),
            '"' => bytes.push(b'"'),
            '\'' => bytes.push(b'\''),
            'x' => {
                let hi = chars
                    .next()
                    .and_then(|c| c.to_digit(16))
                    .ok_or_else(invalid)?;
                let lo = chars
                    .next()
                    .and_then(|c| c.to_digit(16))
                    .ok_or_else(invalid)?;
                let byte = u8::try_from(hi * 16 + lo).map_err(|_| invalid())?;
                if byte > 0x7F {
                    return Err(invalid());
                }
                bytes.push(byte);
            }
            'u' => {
                if chars.next() != Some('{') {
                    return Err(invalid());
                }
                let mut hex = String::new();
                loop {
                    match chars.next().ok_or_else(invalid)? {
                        '}' => break,
                        digit => hex.push(digit),
                    }
                }
                let code = u32::from_str_radix(&hex, 16).map_err(|_| invalid())?;
                let character = char::from_u32(code).ok_or_else(invalid)?;
                let mut buffer = [0u8; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
            '\n' | '\r' => {}
            _ => return Err(invalid()),
        }
    }
    Ok(bytes)
}

/// Builds the error reported for text that is not a literal of `ty`.
pub fn invalid_constant(instance: &str, text: &str, ty: &Ty) -> CodegenError {
    CodegenError::InvalidConstant {
        instance: instance.to_owned(),
        text: text.to_owned(),
        ty: format!("{ty:?}"),
    }
}

fn raw_string_bytes(text: &str) -> Option<Vec<u8>> {
    let body = text.strip_prefix('r')?;
    let hashes = body.len() - body.trim_start_matches('#').len();
    let rest = &body[hashes..];
    let inner = rest.strip_prefix('"')?;
    let terminator = format!("\"{}", "#".repeat(hashes));
    let content = inner.strip_suffix(&terminator)?;
    Some(content.as_bytes().to_vec())
}

/// Decodes a character literal spelling into its Unicode code point.
#[must_use]
pub fn char_code(text: &str) -> Option<u32> {
    let inner = text.trim().strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inner.chars();
    let first = chars.next()?;
    if first != '\\' {
        return if chars.next().is_none() {
            Some(u32::from(first))
        } else {
            None
        };
    }
    let rest: String = chars.collect();
    if let Some(hex) = rest
        .strip_prefix("u{")
        .and_then(|body| body.strip_suffix('}'))
    {
        return u32::from_str_radix(hex, 16).ok();
    }
    if let Some(hex) = rest.strip_prefix('x') {
        let code = u32::from_str_radix(hex, 16).ok()?;
        return (hex.len() == 2 && code <= 0x7F).then_some(code);
    }
    Some(match rest.as_str() {
        "n" => u32::from('\n'),
        "t" => u32::from('\t'),
        "r" => u32::from('\r'),
        "0" => 0,
        "\\" => u32::from('\\'),
        "'" => u32::from('\''),
        "\"" => u32::from('"'),
        _ => return None,
    })
}

/// Parses a signed integer literal, accepting sign, radix prefix, underscores
/// and a numeric suffix.
#[must_use]
pub fn parse_int(text: &str) -> Option<i64> {
    let (negative, digits) = numeric_part(strip_suffix(text))?;
    let digits = digits.replace('_', "");
    let (radix, body) = radix_prefix(&digits);
    let magnitude = u128::from_str_radix(body, radix).ok()?;
    if negative {
        i64::try_from(-i128::try_from(magnitude).ok()?).ok()
    } else {
        i64::try_from(magnitude).ok()
    }
}

/// Parses an unsigned integer literal; a leading `-` is rejected.
#[must_use]
pub fn parse_uint(text: &str) -> Option<u64> {
    let (negative, digits) = numeric_part(strip_suffix(text))?;
    if negative {
        return None;
    }
    let digits = digits.replace('_', "");
    let (radix, body) = radix_prefix(&digits);
    u64::from_str_radix(body, radix).ok()
}

/// Parses a floating-point literal, accepting underscores and a suffix.
#[must_use]
pub fn parse_float(text: &str) -> Option<f64> {
    strip_suffix(text).replace('_', "").parse::<f64>().ok()
}

/// Whether a signed value fits a two's-complement integer of `bits` bits.
#[must_use]
pub fn fits_signed(value: i64, bits: u32) -> bool {
    if bits >= 64 {
        return true;
    }
    let limit = 1i64 << (bits - 1);
    value >= -limit && value < limit
}

/// Whether an unsigned value fits an integer of `bits` bits.
#[must_use]
pub fn fits_unsigned(value: u64, bits: u32) -> bool {
    bits >= 64 || value < (1u64 << bits)
}

fn radix_prefix(digits: &str) -> (u32, &str) {
    let lower = digits.to_ascii_lowercase();
    if lower.starts_with("0x") {
        (16, &digits[2..])
    } else if lower.starts_with("0b") {
        (2, &digits[2..])
    } else if lower.starts_with("0o") {
        (8, &digits[2..])
    } else {
        (10, digits)
    }
}

fn numeric_part(text: &str) -> Option<(bool, &str)> {
    let text = text.trim();
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if text.is_empty() {
        return None;
    }
    Some((negative, text))
}

/// Removes a numeric type suffix such as the `u32` in `0xFF_u32`.
///
/// Float suffixes are only stripped from decimal literals: `f16`/`f32`/`f64`
/// consist of hex digits, so stripping them from `0x1f64` would corrupt it.
fn strip_suffix(text: &str) -> &str {
    let text = text.trim();
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let unsigned = unsigned.strip_prefix('+').unwrap_or(unsigned);
    let decimal = radix_prefix(unsigned).0 == 10;
    for suffix in SUFFIXES {
        if !decimal && suffix.starts_with('f') {
            continue;
        }
        if let Some(stripped) = text.strip_suffix(suffix) {
            let keeps_literal = stripped.ends_with(|c: char| {
                c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '+' || c == '-'
            });
            if keeps_literal && !stripped.is_empty() {
                return stripped;
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_are_removed_only_after_a_literal() {
        assert_eq!(strip_suffix("42u32"), "42");
        assert_eq!(strip_suffix("0xFF_u8"), "0xFF_");
        assert_eq!(strip_suffix("-7i64"), "-7");
        assert_eq!(strip_suffix("1.5f32"), "1.5");
        assert_eq!(strip_suffix("i32"), "i32");
    }

    #[test]
    fn integers_keep_their_radix() {
        assert_eq!(parse_int("-0x1F"), Some(-31));
        assert_eq!(parse_int("0b1010u8"), Some(10));
        assert_eq!(parse_int("1_000_000"), Some(1_000_000));
        assert_eq!(parse_uint("18446744073709551615usize"), Some(u64::MAX));
        assert_eq!(parse_int("1.5"), None);
    }

    #[test]
    fn hex_digits_that_spell_float_suffixes_are_literal_digits() {
        assert_eq!(parse_int("0x1f64"), Some(0x1f64));
        assert_eq!(parse_int("0xaf16"), Some(0xaf16));
        assert_eq!(parse_int("0xdeadf64"), Some(0xdeadf64));
        assert_eq!(parse_int("0xf32"), Some(0xf32));
        assert_eq!(parse_int("0xf64u64"), Some(0xf64));
        assert_eq!(parse_int("0x1F64"), Some(0x1f64));
        assert_eq!(parse_float("1.5f32"), Some(1.5));
        assert_eq!(parse_int("0b101f32"), None);
    }

    #[test]
    fn the_signed_minimum_literal_parses() {
        assert_eq!(parse_int("-9223372036854775808i64"), Some(i64::MIN));
        assert_eq!(parse_int("9223372036854775807i64"), Some(i64::MAX));
        assert_eq!(parse_int("9223372036854775808i64"), None);
        assert_eq!(parse_int("-9223372036854775809i64"), None);
        assert_eq!(parse_int("-0x8000000000000000i64"), Some(i64::MIN));
    }

    #[test]
    fn range_checks_follow_the_declared_width() {
        assert!(fits_signed(127, 8));
        assert!(!fits_signed(128, 8));
        assert!(fits_signed(-128, 8));
        assert!(fits_unsigned(255, 8));
        assert!(!fits_unsigned(256, 8));
    }

    #[test]
    fn char_literals_decode_escapes() {
        assert_eq!(char_code("'a'"), Some(97));
        assert_eq!(char_code("'\\n'"), Some(10));
        assert_eq!(char_code("'\\u{1F600}'"), Some(0x1_F600));
        assert_eq!(char_code("'ab'"), None);
    }

    #[test]
    fn string_literals_decode_escapes() {
        assert_eq!(string_bytes("f", "\"hello\"").expect("plain"), b"hello");
        assert_eq!(
            string_bytes("f", "\"a\\tb\\nc\\\"d\\\\\"").expect("escapes"),
            b"a\tb\nc\"d\\"
        );
        assert_eq!(
            string_bytes("f", "\"\\u{4F60}\\u{597D}\"").expect("unicode"),
            "\u{4F60}\u{597D}".as_bytes()
        );
    }

    #[test]
    fn raw_strings_pass_through_unchanged() {
        assert_eq!(string_bytes("f", "r\"a\\nb\"").expect("raw"), b"a\\nb");
        assert!(string_bytes("f", "\"open").is_err());
        assert!(string_bytes("f", "\"bad \\q escape\"").is_err());
    }
}
