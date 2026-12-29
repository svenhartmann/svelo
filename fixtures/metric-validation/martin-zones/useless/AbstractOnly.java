/*
 * Source: Robert C. Martin, "Agile Software Development, Principles, Patterns,
 * and Practices" (2002) & "Clean Architecture" (2017), Ch. 14.
 *
 * Package `useless`: purely abstract (A = 1.0) and maximally unstable
 * (Ca = 0, Ce = 1, I = 1.0) -> D' = |1.0 + 1.0 - 1.0| = 1.0, A + I > 1.0
 * -> Zone of Uselessness.
 */
package useless;

import pain.Concrete;

public interface AbstractOnly {
    Concrete create();
}
