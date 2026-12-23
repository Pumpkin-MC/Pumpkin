/* What JOML, taken from the 1.21.1 server (`remap::official`), asks of its own internals, with
 * its default options: no Unsafe, no fast sine, no `fma`. */
package org.joml;

import java.text.NumberFormat;

public final class Runtime {
    public static final boolean HAS_Math_fma = false;

    private Runtime() {}

    // shortcut: the text of a vector is Java's of its numbers, not JOML's scientific format.
    public static String format(double number, NumberFormat format) {
        return Double.toString(number);
    }

    public static String formatNumbers(String text) {
        return text;
    }

    public static boolean equals(float a, float b, float delta) {
        return Float.floatToIntBits(a) == Float.floatToIntBits(b) || java.lang.Math.abs(a - b) <= delta;
    }

    public static boolean equals(double a, double b, double delta) {
        return Double.doubleToLongBits(a) == Double.doubleToLongBits(b) || java.lang.Math.abs(a - b) <= delta;
    }
}
