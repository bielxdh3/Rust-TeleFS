//! Phone number entry. The agent sends whatever we give it to Telegram, so the UI normalises the
//! input first and shows the result before sending, so a typo is caught before a code is spent.

/// Why a phone number was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneError {
    Empty,
    /// Letters or other symbols that are not part of a phone number.
    InvalidCharacters,
    /// Fewer digits than any real number has.
    TooShort,
    /// More digits than E.164 allows (15).
    TooLong,
}

impl std::fmt::Display for PhoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "Enter your phone number.",
            Self::InvalidCharacters => "Use digits only (spaces, dashes and brackets are fine).",
            Self::TooShort => "That number is too short. Include the area code.",
            Self::TooLong => "That number is too long.",
        })
    }
}

/// Turn what the person typed into `+<digits>`.
///
/// - Spaces, dots, dashes and brackets are ignored.
/// - `+` or `00` mark an international number.
/// - Without a country prefix, a 10 or 11 digit number (area code + 8 or 9 digits) is taken as
///   Brazilian and gets `+55`, the convention of the app this replaces.
/// - Anything else must carry its country code.
pub fn normalize(input: &str) -> Result<String, PhoneError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(PhoneError::Empty);
    }
    let (plus, rest) = match s.strip_prefix('+') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let mut digits = String::with_capacity(rest.len());
    for c in rest.chars() {
        match c {
            '0'..='9' => digits.push(c),
            ' ' | '.' | '-' | '(' | ')' => {}
            _ => return Err(PhoneError::InvalidCharacters),
        }
    }
    let international = if plus {
        digits
    } else if let Some(d) = digits.strip_prefix("00") {
        d.to_owned()
    } else if matches!(digits.len(), 10 | 11) {
        format!("55{digits}")
    } else {
        // A local number we cannot place: ask for the country code.
        return Err(if digits.len() > 15 {
            PhoneError::TooLong
        } else {
            PhoneError::TooShort
        });
    };
    // E.164: at most 15 digits; nothing real is shorter than 8 with its country code.
    match international.len() {
        0..8 => Err(PhoneError::TooShort),
        16.. => Err(PhoneError::TooLong),
        _ => Ok(format!("+{international}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn international_forms_are_equivalent() {
        for s in [
            "+55 11 98765-4321",
            "005511987654321",
            "+55 (11) 98765.4321",
            "  +5511987654321  ",
        ] {
            assert_eq!(normalize(s).as_deref(), Ok("+5511987654321"), "{s}");
        }
        assert_eq!(normalize("+1 415 555 0100").as_deref(), Ok("+14155550100"));
        assert_eq!(
            normalize("0044 20 7946 0958").as_deref(),
            Ok("+442079460958")
        );
    }

    #[test]
    fn local_brazilian_numbers_get_the_country_code() {
        // area code + 9 digits (mobile) and + 8 digits (landline)
        assert_eq!(
            normalize("(11) 98765-4321").as_deref(),
            Ok("+5511987654321")
        );
        assert_eq!(normalize("21 3456 7890").as_deref(), Ok("+552134567890"));
    }

    #[test]
    fn incomplete_or_garbage_input_is_refused() {
        assert_eq!(normalize(""), Err(PhoneError::Empty));
        assert_eq!(normalize("   "), Err(PhoneError::Empty));
        assert_eq!(normalize("98765-4321"), Err(PhoneError::TooShort));
        assert_eq!(normalize("+55 11"), Err(PhoneError::TooShort));
        assert_eq!(normalize("+"), Err(PhoneError::TooShort));
        assert_eq!(normalize("call me"), Err(PhoneError::InvalidCharacters));
        assert_eq!(
            normalize("+55 11 9876x4321"),
            Err(PhoneError::InvalidCharacters)
        );
        assert_eq!(
            normalize("1+5511987654321"),
            Err(PhoneError::InvalidCharacters)
        );
        assert_eq!(normalize("+1234567890123456"), Err(PhoneError::TooLong));
    }
}
