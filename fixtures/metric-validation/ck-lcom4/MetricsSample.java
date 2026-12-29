/*
 * Canonical Chidamber & Kemerer (1994) and Hitz & Montazeri (1995) LCOM4 fixture.
 *
 * Sources:
 * - S. R. Chidamber, C. F. Kemerer, "A Metrics Suite for Object Oriented Design",
 *   IEEE TSE 20(6), 1994 (WMC, DIT, NOC, CBO, RFC).
 * - M. Hitz, B. Montazeri, "Measuring Coupling and Cohesion in Object-Oriented Systems",
 *   ISAA 1995 (LCOM4).
 *
 * Expected values (JDK javac scanner, java.lang.Object at depth 0):
 * - Base: DIT=1, NOC=1
 * - Mid:  DIT=2, NOC=1
 * - Leaf: DIT=3, NOC=0, CBO=2 (DepA, DepB), RFC=4 (m1, m2, DepA.f, DepB.g), WMC=3 (2 + 1)
 * - CohesiveOne: LCOM4=1 (two methods share field `x`)
 * - SplitTwo:    LCOM4=2 (two methods access disjoint fields `x`, `y`)
 * - SplitThree:  LCOM4=3 (three methods access disjoint fields `x`, `y`, `z`)
 */
package ck;

public class MetricsSample {}

class Base {}

class Mid extends Base {}

class DepA {
    int f() {
        return 1;
    }
}

class DepB {
    int g() {
        return 2;
    }
}

class Leaf extends Mid {
    private DepA depA;
    private DepB depB;

    int m1(boolean flag) {
        if (flag) {
            return depA.f();
        }
        return 0;
    }

    int m2() {
        return depB.g();
    }
}

class CohesiveOne {
    private int x;

    int readX() {
        return x;
    }

    void writeX(int v) {
        x = v;
    }
}

class SplitTwo {
    private int x;
    private int y;

    int readX() {
        return x;
    }

    int readY() {
        return y;
    }
}

class SplitThree {
    private int x;
    private int y;
    private int z;

    int readX() {
        return x;
    }

    int readY() {
        return y;
    }

    int readZ() {
        return z;
    }
}
