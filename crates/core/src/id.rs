//! Identifiers of the objects in a vault.

use std::fmt;

/// A 16 byte object identifier, written as 32 lowercase hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Id(pub [u8; 16]);

impl Id {
    /// Reads the written form. Uppercase is refused so that every mark has one spelling.
    pub fn parse(text: &str) -> Option<Id> {
        if text.len() != 32 {
            return None;
        }
        let mut id = [0; 16];
        for (byte, pair) in id.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
            let &[high, low] = pair else { return None };
            *byte = digit(high)? << 4 | digit(low)?;
        }
        Some(Id(id))
    }
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

#[cfg(test)]
mod tests {
    use super::Id;

    #[test]
    fn only_the_written_form_parses() {
        let text = "00ff10ab00000000000000000000000f";
        let id = Id::parse(text).map(|id| id.to_string());
        assert_eq!(id.as_deref(), Some(text));
        for bad in [
            "",
            "00FF10AB00000000000000000000000F",
            "00ff10ab00000000000000000000000",
            "00ff10ab00000000000000000000000f0",
            "00ff10ab00000000000000000000000g",
            "+0ff10ab00000000000000000000000f",
            "中中中中中中中中中中ab",
        ] {
            assert_eq!(Id::parse(bad), None, "{bad}");
        }
    }
}
