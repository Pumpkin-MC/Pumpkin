/*
 * Guava's `Floats.constrainToRange` and `min`, as the library writes them. Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/com/google/common/primitives/*.java
 */
package com.google.common.primitives;

public final class Floats {
    private Floats() {}

    public static float constrainToRange(float value, float min, float max) {
        if (!(min <= max)) {
            throw new IllegalArgumentException("min (" + min + ") must be less than or equal to max (" + max + ")");
        }
        return Math.min(Math.max(value, min), max);
    }

    public static float min(float... array) {
        if (array.length == 0) {
            throw new IllegalArgumentException();
        }
        float min = array[0];
        for (int i = 1; i < array.length; i++) {
            min = Math.min(min, array[i]);
        }
        return min;
    }
}
