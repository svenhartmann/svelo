//! Shared test-coverage helpers used across desktop views and exports.

use svelo_engine::CoverageCounter;

/// The covered share of a valid counter, 0 to 1: the one rule for a
/// usable coverage count everywhere (`total > 0`, `covered <= total`).
pub(crate) fn share(c: &CoverageCounter) -> Option<f64> {
    (c.total > 0 && c.covered <= c.total).then_some(c.covered as f64 / c.total as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A counter is valid with lines to count and no more covered than
    /// total; its share is then 0 to 1.
    #[test]
    fn only_a_valid_counter_has_a_share() {
        let c = |covered, total| CoverageCounter { covered, total };
        assert_eq!(share(&c(3, 4)), Some(0.75));
        assert_eq!(share(&c(4, 4)), Some(1.0));
        assert_eq!(share(&c(0, 0)), None);
        assert_eq!(share(&c(5, 4)), None);
    }
}
