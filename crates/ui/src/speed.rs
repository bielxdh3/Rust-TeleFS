//! Stub.

pub fn parse_speed(_typed: &str) -> Result<u64, &'static str> {
    Err("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_typed_number_is_megabytes_per_second_with_either_decimal_mark() {
        for (typed, bytes) in [
            ("1", 1_000_000),
            (" 2.5 ", 2_500_000),
            ("2,5", 2_500_000),
            ("0,1", 100_000),
            ("10000", 10_000_000_000),
        ] {
            assert_eq!(parse_speed(typed), Ok(bytes), "{typed}");
        }
    }

    #[test]
    fn zero_negative_absurd_and_not_numbers_are_refused_saying_why() {
        for (typed, why) in [
            ("", "Type a number of MB/s."),
            ("abc", "Type a number of MB/s."),
            ("NaN", "Type a number of MB/s."),
            ("0", "The lowest limit is 0.1 MB/s."),
            ("-3", "The lowest limit is 0.1 MB/s."),
            ("0,05", "The lowest limit is 0.1 MB/s."),
            ("10001", "The highest limit is 10000 MB/s."),
            ("1e30", "The highest limit is 10000 MB/s."),
            ("inf", "The highest limit is 10000 MB/s."),
        ] {
            assert_eq!(parse_speed(typed), Err(why), "{typed:?}");
        }
    }
}
