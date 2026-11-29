pub const LENGTH_UNITS: &[&str] = &["mm", "cm", "m", "in"];

/// Units a parameter may have besides a length: an angle in degrees, and a
/// whole number such as the copies of a pattern.
pub const OTHER_UNITS: &[&str] = &["deg", "count"];

fn mm_per(unit: &str) -> Option<f64> {
    Some(match unit {
        "mm" => 1.0,
        "cm" => 10.0,
        "m" => 1000.0,
        "in" => 25.4,
        _ => return None,
    })
}

/// Converts a value between two units of the same kind: two lengths, or a
/// unit that is not a length to itself.
pub fn convert(value: f64, from: &str, to: &str) -> Option<f64> {
    if from == to && OTHER_UNITS.contains(&from) {
        return Some(value);
    }
    Some(value * mm_per(from)? / mm_per(to)?)
}

/// Whether a parameter may be given in `unit` in a document measured in `document`.
pub fn parameter_unit_ok(unit: &str, document: &str) -> bool {
    OTHER_UNITS.contains(&unit) || convert(1.0, unit, document).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts_lengths() {
        assert_eq!(convert(12.0, "cm", "mm"), Some(120.0));
        assert_eq!(convert(1.0, "in", "mm"), Some(25.4));
        assert_eq!(convert(30.0, "deg", "deg"), Some(30.0));
        assert_eq!(convert(30.0, "deg", "mm"), None);
        assert!(parameter_unit_ok("count", "mm") && !parameter_unit_ok("furlong", "mm"));
        assert_eq!(convert(1.0, "furlong", "mm"), None);
    }
}
