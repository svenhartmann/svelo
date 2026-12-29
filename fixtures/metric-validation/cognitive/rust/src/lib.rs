//! Canonical Cognitive Complexity reference fixture (Rust, `syn`-AST scanner).
//!
//! Source: G. Ann Campbell, "Cognitive Complexity - A new way of measuring
//! understandability" (SonarSource Whitepaper v1.7, Appendix B & C).
//!
//! Expected Svelo cognitive complexity scores:
//! - `sum_of_primes`: 7  (for +1, nested for +2, nested if +3, labeled continue +1)
//! - `flat_match`: 1     (single match +1 regardless of arm count)
//! - `nested_if`: 7      (if +1, nested if +2, nested if +3, else +1)
//! - `same_boolean_chain`: 1  (single logical operator sequence `&&`)
//! - `mixed_boolean_chain`: 3 (operator switches `&&` -> `||` -> `&&`)
//! - `early_return`: 1   (if +1, early return +0)
//! - `direct_recursion`: 1 (if +1, direct recursion +0 characterized gap vs SonarSource +1)

pub fn sum_of_primes(max: u32) -> u32 {
    let mut total = 0;
    'outer: for i in 2..=max {
        for j in 2..i {
            if i % j == 0 {
                continue 'outer;
            }
        }
        total += i;
    }
    total
}

pub fn flat_match(code: u32) -> &'static str {
    match code {
        1 => "one",
        2 => "two",
        3 => "three",
        _ => "other",
    }
}

pub fn nested_if(a: bool, b: bool, c: bool) -> i32 {
    let mut out = 0;
    if a {
        if b {
            if c {
                out = 1;
            } else {
                out = 2;
            }
        }
    }
    out
}

pub fn same_boolean_chain(a: bool, b: bool, c: bool, d: bool) -> bool {
    a && b && c && d
}

pub fn mixed_boolean_chain(a: bool, b: bool, c: bool, d: bool) -> bool {
    a && b || c && d
}

pub fn early_return(x: i32) -> i32 {
    if x <= 0 {
        return 0;
    }
    x * 2
}

pub fn direct_recursion(n: u32) -> u32 {
    if n <= 1 {
        return 1;
    }
    n * direct_recursion(n - 1)
}
