/*
 * Source: Robert C. Martin, "Agile Software Development, Principles, Patterns,
 * and Practices" (2002) & "Clean Architecture" (2017), Ch. 14.
 *
 * Package `client`: concrete (A = 0.0) and maximally unstable
 * (Ca = 0, Ce = 1, I = 1.0) -> D' = |0.0 + 1.0 - 1.0| = 0.0 -> Main Sequence.
 */
package client;

import pain.Concrete;

public class App {
    public int run(Concrete concrete) {
        return concrete.value();
    }
}
