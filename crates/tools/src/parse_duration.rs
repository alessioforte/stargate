use regex::Regex;
use std::time::Duration;

#[derive(Debug)]
pub enum ParseDurationError {
    InvalidFormat,
    InvalidNumber,
    UnknownUnit,
}

impl std::fmt::Display for ParseDurationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseDurationError::InvalidFormat => write!(f, "Invalid duration format"),
            ParseDurationError::InvalidNumber => write!(f, "Invalid number in duration"),
            ParseDurationError::UnknownUnit => write!(f, "Unknown time unit in duration"),
        }
    }
}

pub fn deserialize_duration<'de, D>(deserializer: D) -> Result<Duration, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s: String = serde::Deserialize::deserialize(deserializer)?;
    parse_duration(&s).map_err(serde::de::Error::custom)
}

pub fn serialize_duration<S>(duration: &Duration, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let duration_str = duration_to_string(duration);
    serializer.serialize_str(&duration_str)
}

pub fn duration_to_string(duration: &Duration) -> String {
    let seconds = duration.as_secs();
    if seconds >= 604_800 {
        format!("{}w", seconds / 604_800)
    } else if seconds >= 86_400 {
        format!("{}d", seconds / 86_400)
    } else if seconds >= 3_600 {
        format!("{}h", seconds / 3_600)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else if seconds != 0 {
        format!("{seconds}s")
    } else if duration.as_millis() != 0 {
        format!("{}ms", duration.as_millis())
    } else if duration.as_micros() != 0 {
        format!("{}us", duration.as_micros())
    } else {
        format!("{}ns", duration.as_nanos())
    }
}

pub fn parse_duration(input: &str) -> Result<Duration, ParseDurationError> {
    let re = Regex::new(r"(?i)^(\d+)(s|m|h|d|w|ns|us|ms)$")
        .map_err(|_| ParseDurationError::InvalidFormat)?;
    if let Some(caps) = re.captures(input.trim()) {
        // Parse the number as i64: a literal beyond the signed range is
        // invalid, and every unit multiplies it with an overflow check.
        let value = caps[1]
            .parse::<i64>()
            .map_err(|_| ParseDurationError::InvalidNumber)?
            .try_into()
            .map_err(|_| ParseDurationError::InvalidNumber)?;
        let unit = &caps[2].to_lowercase();

        match unit.as_str() {
            "ns" => Ok(Duration::from_nanos(value)),
            "us" => Ok(Duration::from_micros(value)),
            "ms" => Ok(Duration::from_millis(value)),
            "s" => Ok(Duration::from_secs(value)),
            "m" => Ok(Duration::from_secs(
                value
                    .checked_mul(60)
                    .ok_or(ParseDurationError::InvalidNumber)?,
            )),
            "h" => Ok(Duration::from_secs(
                value
                    .checked_mul(3_600)
                    .ok_or(ParseDurationError::InvalidNumber)?,
            )),
            "d" => Ok(Duration::from_secs(
                value
                    .checked_mul(86_400)
                    .ok_or(ParseDurationError::InvalidNumber)?,
            )),
            "w" => Ok(Duration::from_secs(
                value
                    .checked_mul(604_800)
                    .ok_or(ParseDurationError::InvalidNumber)?,
            )),
            _ => Err(ParseDurationError::UnknownUnit),
        }
    } else {
        Err(ParseDurationError::InvalidFormat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflowing_durations_return_errors_without_panicking() {
        // The full signed range fits in whole seconds; every larger unit
        // multiplies it past the representable range and must fail cleanly.
        assert!(parse_duration("9223372036854775807s").is_ok());
        assert!(parse_duration("9223372036854775808s").is_err());
        for unit in ["m", "h", "d", "w"] {
            assert!(parse_duration(&format!("9223372036854775807{unit}")).is_err());
        }
    }

    #[test]
    fn testparse_duration() {
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(
            parse_duration("1500us").unwrap(),
            Duration::from_micros(1500)
        );
        assert_eq!(
            parse_duration("2000000ns").unwrap(),
            Duration::from_nanos(2000000)
        );
        assert_eq!(parse_duration("10s").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("2h").unwrap(), Duration::from_secs(7_200));
        assert_eq!(parse_duration("1d").unwrap(), Duration::from_secs(86_400));
        assert_eq!(
            parse_duration("3w").unwrap(),
            Duration::from_secs(3 * 604_800)
        );
        assert_eq!(parse_duration("0s").unwrap(), Duration::ZERO);
    }

    #[test]
    fn test_case_insensitive_units() {
        assert_eq!(parse_duration("5M").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("10D").unwrap(), Duration::from_secs(864_000));
    }

    #[test]
    fn test_invalid_format() {
        assert!(matches!(
            parse_duration(""),
            Err(ParseDurationError::InvalidFormat)
        ));
        assert!(matches!(
            parse_duration("  "),
            Err(ParseDurationError::InvalidFormat)
        ));
        assert!(matches!(
            parse_duration("nope"),
            Err(ParseDurationError::InvalidFormat)
        ));
        assert!(matches!(
            parse_duration("2"),
            Err(ParseDurationError::InvalidFormat)
        ));
        assert!(matches!(
            parse_duration("m"),
            Err(ParseDurationError::InvalidFormat)
        ));
    }

    #[test]
    fn test_invalid_number() {
        assert!(matches!(
            parse_duration("xs"),
            Err(ParseDurationError::InvalidFormat)
        ));
        assert!(matches!(
            parse_duration("1.5h"),
            Err(ParseDurationError::InvalidFormat)
        ));
    }
}
