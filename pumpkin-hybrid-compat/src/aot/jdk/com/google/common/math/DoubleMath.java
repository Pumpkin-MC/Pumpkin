/* Guava's `DoubleMath.fuzzyEquals`. Compiled into `library/`. */
package com.google.common.math;

public final class DoubleMath {
    private DoubleMath() {}

    public static boolean fuzzyEquals(double a, double b, double tolerance) {
        if (!(tolerance >= 0)) {
            throw new IllegalArgumentException("tolerance (" + tolerance + ") must be >= 0");
        }
        return Math.abs(a - b) <= tolerance || a == b || (a != a && b != b);
    }
}
