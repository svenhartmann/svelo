//! Multi-language parity tests ensuring `preflight` and `check --changed` match
//! `full check` at both `modules.depth = 0` and file depth.

#[path = "support/lang_parity_matrix.rs"]
mod lang_parity_matrix;

use lang_parity_matrix::{
    assert_incremental_matches_full, assert_preflight_matches_full, parity_cases,
};

#[test]
fn preflight_matches_full_check_across_languages_and_depths() {
    for case in parity_cases() {
        for depth in [0u8, 5u8] {
            assert_preflight_matches_full(&case, depth);
        }
    }
}

#[test]
fn incremental_check_matches_full_check_across_languages_and_depths() {
    for case in parity_cases() {
        for depth in [0u8, 5u8] {
            assert_incremental_matches_full(&case, depth);
        }
    }
}
