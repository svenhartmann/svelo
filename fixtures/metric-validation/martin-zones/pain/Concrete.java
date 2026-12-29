/*
 * Source: Robert C. Martin, "Agile Software Development, Principles, Patterns,
 * and Practices" (2002) & "Clean Architecture" (2017), Ch. 14.
 *
 * Package `pain`: concrete (A = 0.0) and maximally stable (Ca = 2, Ce = 0, I = 0.0)
 * -> D' = |0.0 + 0.0 - 1.0| = 1.0, A + I < 1.0 -> Zone of Pain.
 */
package pain;

public class Concrete {
    public int value() {
        return 42;
    }
}
