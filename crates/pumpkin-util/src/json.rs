use serde::Deserialize;

/// Decodes a JSON float after serde has buffered an enum payload.
pub fn deserialize_float<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f32, D::Error> {
    serde_json::Number::deserialize(deserializer)?
        .as_f64()
        .map(|number| number as f32)
        .ok_or_else(|| serde::de::Error::custom("Invalid float"))
}

/// Decodes an integer using Gson numeric conversion rules.
pub fn deserialize_java_int<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<i32, D::Error> {
    let bytes = deserialize_java_long(deserializer)?.to_le_bytes();
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Decodes a long using Gson numeric conversion rules.
pub fn deserialize_java_long<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<i64, D::Error> {
    // LazilyParsedNumber truncates fractions and keeps the low bits.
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
    let mut value = if power >= 64 {
        0
    } else {
        let mut value = digits[..length].iter().fold(0u64, |value, digit| {
            value.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'))
        });
        for _ in 0..power {
            value = value.wrapping_mul(10);
        }
        value
    };
    if negative {
        value = value.wrapping_neg();
    }
    Ok(i64::from_ne_bytes(value.to_ne_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gson_integer_conversion_preserves_decimal_lexemes() -> Result<(), serde_json::Error> {
        for (json, expected) in [
            ("2", 2),
            ("2.0", 2),
            ("7.9", 7),
            ("-7.9", -7),
            ("9007199254740993.0", 1),
            ("9007199254740993", 1),
            ("18446744073709551615.0", -1),
            ("1e1000", 0),
        ] {
            let value: serde_json::Value = serde_json::from_str(json)?;
            assert_eq!(deserialize_java_int(&value)?, expected, "{json}");
        }
        Ok(())
    }
}
