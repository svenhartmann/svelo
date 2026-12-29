"""Canonical Cognitive Complexity reference fixture (Python, ast scanner).

Source: G. Ann Campbell, "Cognitive Complexity - A new way of measuring
understandability" (SonarSource Whitepaper v1.7, Appendix B & C).

Expected Svelo cognitive complexity scores:
- sum_of_primes: 6       (for +1, nested for +2, nested if +3; Python has no labeled continue)
- flat_match: 1          (single match +1 regardless of case count)
- nested_if: 7           (if +1, nested if +2, nested if +3, else +1)
- same_boolean_chain: 1  (single logical operator sequence `and`)
- mixed_boolean_chain: 3 (operator switches `and` -> `or` -> `and`)
- early_return: 1        (if +1, early return +0)
- direct_recursion: 1    (if +1, direct recursion +0 characterized gap vs SonarSource +1)
"""


def sum_of_primes(limit: int) -> int:
    total = 0
    for i in range(2, limit + 1):
        for j in range(2, i):
            if i % j == 0:
                break
        else:
            total += i
    return total


def flat_match(code: int) -> str:
    match code:
        case 1:
            return "one"
        case 2:
            return "two"
        case 3:
            return "three"
        case _:
            return "other"


def nested_if(a: bool, b: bool, c: bool) -> int:
    out = 0
    if a:
        if b:
            if c:
                out = 1
            else:
                out = 2
    return out


def same_boolean_chain(a: bool, b: bool, c: bool, d: bool) -> bool:
    return a and b and c and d


def mixed_boolean_chain(a: bool, b: bool, c: bool, d: bool) -> bool:
    return a and b or c and d


def early_return(x: int) -> int:
    if x <= 0:
        return 0
    return x * 2


def direct_recursion(n: int) -> int:
    if n <= 1:
        return 1
    return n * direct_recursion(n - 1)
