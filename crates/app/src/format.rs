//! Small display formatting helpers.

/// Compact token count: "950 tok", "12.3k tok", "1.2M tok".
pub fn fmt_tokens(n: u64) -> String {
    if n < 1_000 {
        format!("{n} tok")
    } else if n < 1_000_000 {
        format!("{:.1}k tok", n as f64 / 1_000.0)
    } else {
        format!("{:.1}M tok", n as f64 / 1_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_tokens;

    #[test]
    fn formats_compactly() {
        assert_eq!(fmt_tokens(0), "0 tok");
        assert_eq!(fmt_tokens(950), "950 tok");
        assert_eq!(fmt_tokens(12_345), "12.3k tok");
        assert_eq!(fmt_tokens(1_234_567), "1.2M tok");
    }
}
