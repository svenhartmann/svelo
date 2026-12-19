//! Integration tests for duplicate-entry rejection in `svelo_update::checksum::expected`.

use svelo_update::checksum::expected;

#[test]
fn rejects_duplicate_entries_with_different_digests() {
    let sums = "1111  a.dmg\n2222  a.dmg\n";
    assert_eq!(
        expected(sums, "SHA256SUMS", "a.dmg"),
        Err("SHA256SUMS lists a.dmg more than once".to_string())
    );

    let interleaved = "1111  a.dmg\n3333  other.tar.gz\n2222  a.dmg\n4444  a.dmg\n";
    assert_eq!(
        expected(interleaved, "release.sums", "a.dmg"),
        Err("release.sums lists a.dmg more than once".to_string())
    );

    let crlf = "1111  a.dmg\r\n2222  a.dmg\r\n";
    assert_eq!(
        expected(crlf, "SHA256SUMS", "a.dmg"),
        Err("SHA256SUMS lists a.dmg more than once".to_string())
    );
}

#[test]
fn rejects_duplicate_entries_with_identical_digests() {
    let sums = "aaaa  a.dmg\naaaa  a.dmg\n";
    assert_eq!(
        expected(sums, "SHA256SUMS", "a.dmg"),
        Err("SHA256SUMS lists a.dmg more than once".to_string())
    );

    let crlf = "aaaa  a.dmg\r\naaaa  a.dmg\r\n";
    assert_eq!(
        expected(crlf, "SHA256SUMS", "a.dmg"),
        Err("SHA256SUMS lists a.dmg more than once".to_string())
    );
}

#[test]
fn lookalike_prefix_names_are_not_treated_as_duplicates() {
    let sums = "\
aaaa  a.dmg.sha256\n\
bbbb  a.dmg\n\
cccc  a.dmg.sig\n\
dddd  prefix-a.dmg\n";
    assert_eq!(
        expected(sums, "SHA256SUMS", "a.dmg"),
        Ok("bbbb".to_string())
    );
    assert_eq!(
        expected(sums, "SHA256SUMS", "a.dmg.sha256"),
        Ok("aaaa".to_string())
    );
    assert_eq!(
        expected(sums, "SHA256SUMS", "a.dmg.sig"),
        Ok("cccc".to_string())
    );
}

#[test]
fn preserves_zero_and_single_match_behavior_including_crlf() {
    assert_eq!(
        expected("", "SHA256SUMS", "a.dmg"),
        Err("SHA256SUMS lists no a.dmg".to_string())
    );

    let only_lookalikes = "aaaa  a.dmg.sha256\ncccc  a.dmg.sig\n";
    assert_eq!(
        expected(only_lookalikes, "release.sums", "a.dmg"),
        Err("release.sums lists no a.dmg".to_string())
    );

    let single_lf = "aaaa  other.tar.gz\nbbbb  a.dmg\n";
    assert_eq!(
        expected(single_lf, "SHA256SUMS", "a.dmg"),
        Ok("bbbb".to_string())
    );

    let single_no_trailing_newline = "bbbb  a.dmg";
    assert_eq!(
        expected(single_no_trailing_newline, "SHA256SUMS", "a.dmg"),
        Ok("bbbb".to_string())
    );

    let single_crlf = "aaaa  other.tar.gz\r\nbbbb  a.dmg\r\n";
    assert_eq!(
        expected(single_crlf, "SHA256SUMS", "a.dmg"),
        Ok("bbbb".to_string())
    );
}
