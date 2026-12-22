use serde::Deserialize;

/// Decodes an integer using Gson numeric conversion rules.
pub fn deserialize_java_int<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<i32, D::Error> {
    // Gson's LazilyParsedNumber.intValue truncates decimal fractions and keeps the low 32 bits.
    let number = serde_json::Number::deserialize(deserializer)?.to_string();
    let (mantissa, exponent) = number
        .split_once(['e', 'E'])
        .map_or((number.as_str(), 0), |(mantissa, exponent)| {
            (mantissa, exponent.parse::<i64>().unwrap_or(i64::MAX))
        });
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let fractional = mantissa
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    let digits: Vec<_> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let fractional = i64::try_from(fractional).map_err(serde::de::Error::custom)?;
    let power = exponent.saturating_sub(fractional);
    let length = if power < 0 {
        digits
            .len()
            .saturating_sub(usize::try_from(power.unsigned_abs()).unwrap_or(usize::MAX))
    } else {
        digits.len()
    };
    let mut value = if power >= 32 {
        0
    } else {
        let mut value = digits[..length].iter().fold(0u32, |value, digit| {
            value.wrapping_mul(10).wrapping_add(u32::from(digit - b'0'))
        });
        for _ in 0..power {
            value = value.wrapping_mul(10);
        }
        value
    };
    if negative {
        value = value.wrapping_neg();
    }
    Ok(i32::from_ne_bytes(value.to_ne_bytes()))
}
