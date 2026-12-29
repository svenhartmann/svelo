/**
 * Canonical Cognitive Complexity reference fixture (TypeScript).
 *
 * Source: G. Ann Campbell, "Cognitive Complexity - A new way of measuring
 * understandability" (SonarSource Whitepaper v1.7, Appendix B & C).
 *
 * Expected Svelo cognitive complexity scores:
 * - sumOfPrimes: 7       (for +1, nested for +2, nested if +3, labeled continue +1)
 * - flatSwitch: 1        (single switch +1 regardless of case count)
 * - nestedIf: 7          (if +1, nested if +2, nested if +3, else +1)
 * - sameBooleanChain: 1  (single logical operator sequence `&&`)
 * - mixedBooleanChain: 3 (operator switches `&&` -> `||` -> `&&`)
 * - earlyReturn: 1       (if +1, early return +0)
 * - directRecursion: 1   (if +1, direct recursion +0 characterized gap vs SonarSource +1)
 */

export function sumOfPrimes(max: number): number {
  let total = 0;
  outer: for (let i = 2; i <= max; i++) {
    for (let j = 2; j < i; j++) {
      if (i % j === 0) {
        continue outer;
      }
    }
    total += i;
  }
  return total;
}

export function flatSwitch(code: number): string {
  switch (code) {
    case 1:
      return "one";
    case 2:
      return "two";
    case 3:
      return "three";
    default:
      return "other";
  }
}

export function nestedIf(a: boolean, b: boolean, c: boolean): number {
  let out = 0;
  if (a) {
    if (b) {
      if (c) {
        out = 1;
      } else {
        out = 2;
      }
    }
  }
  return out;
}

export function sameBooleanChain(a: boolean, b: boolean, c: boolean, d: boolean): boolean {
  return a && b && c && d;
}

export function mixedBooleanChain(a: boolean, b: boolean, c: boolean, d: boolean): boolean {
  return (a && b) || (c && d);
}

export function earlyReturn(x: number): number {
  if (x <= 0) {
    return 0;
  }
  return x * 2;
}

export function directRecursion(n: number): number {
  if (n <= 1) {
    return 1;
  }
  return n * directRecursion(n - 1);
}
