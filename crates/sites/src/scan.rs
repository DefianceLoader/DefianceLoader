//! The masked signature scan: every place a parsed signature occurs in an image.
//!
//! [`crate::Image::find`] builds on it and adds the rule that a signature must
//! match exactly once; call [`scan`] directly to see every match.

/// Every offset in `image` where `pattern` occurs. The first fixed byte is
/// skipped to, one candidate at a time, so wildcards at the front cost nothing.
/// A pattern with no fixed byte matches nowhere.
pub fn scan(image: &[u8], pattern: &[Option<u8>]) -> Vec<usize> {
    let mut out = Vec::new();
    let Some((lead, first)) = pattern
        .iter()
        .enumerate()
        .find_map(|(i, b)| b.map(|b| (i, b)))
    else {
        return out;
    };
    if image.len() < pattern.len() {
        return out;
    }
    let last = image.len() - pattern.len();
    let mut at = 0;
    while at <= last {
        let Some(skip) = image[at + lead..=last + lead]
            .iter()
            .position(|&b| b == first)
        else {
            break;
        };
        let start = at + skip;
        let window = &image[start..start + pattern.len()];
        if pattern
            .iter()
            .zip(window)
            .all(|(p, &b)| p.is_none_or(|p| p == b))
        {
            out.push(start);
        }
        at = start + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::parse;

    #[test]
    fn finds_only_where_the_fixed_bytes_are() {
        let image = [0x00, 0x48, 0x8b, 0x11, 0x48, 0x8b, 0x22];
        assert_eq!(scan(&image, &parse("488b").unwrap()), vec![1, 4]);
        assert_eq!(scan(&image, &parse("488b11").unwrap()), vec![1]);
        assert!(scan(&image, &parse("488b33").unwrap()).is_empty());
    }

    #[test]
    fn leading_wildcards_and_short_images() {
        let image = [0x11, 0x48, 0x8b];
        assert_eq!(scan(&image, &parse("??488b").unwrap()), vec![0]);
        assert!(scan(&image, &parse("??????").unwrap()).is_empty());
        assert!(scan(&image, &parse("11488b00").unwrap()).is_empty());
    }
}
