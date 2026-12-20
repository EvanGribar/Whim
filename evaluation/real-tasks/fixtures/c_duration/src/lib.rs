//! Parse human durations like "1h30m", "45s" or "2h5s" into seconds.

#[derive(Debug, PartialEq)]
pub enum ParseError {
    Empty,
    BadUnit(char),
    MissingNumber,
    TrailingNumber,
}

pub fn parse_duration(input: &str) -> Result<u64, ParseError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ParseError::Empty);
    }
    let mut total = 0u64;
    let mut current = 0u64;
    for c in s.chars() {
        if let Some(d) = c.to_digit(10) {
            current = current + d as u64;
            continue;
        }
        let unit = match c {
            'h' => 3600,
            'm' => 60,
            's' => 1,
            other => return Err(ParseError::BadUnit(other)),
        };
        total += current * unit;
        current = 0;
    }
    if current != 0 {
        return Err(ParseError::TrailingNumber);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_units() {
        assert_eq!(parse_duration("45s"), Ok(45));
        assert_eq!(parse_duration("2m"), Ok(120));
    }

    #[test]
    fn combined() {
        assert_eq!(parse_duration("1h30m"), Ok(5400));
        assert_eq!(parse_duration("2h5s"), Ok(7205));
    }

    #[test]
    fn errors() {
        assert_eq!(parse_duration(""), Err(ParseError::Empty));
        assert_eq!(parse_duration("5x"), Err(ParseError::BadUnit('x')));
        assert_eq!(parse_duration("10"), Err(ParseError::TrailingNumber));
    }
}
