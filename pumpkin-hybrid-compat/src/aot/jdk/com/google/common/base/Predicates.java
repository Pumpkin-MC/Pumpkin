/* Guava's `Predicates`. Compiled into `library/`. */
package com.google.common.base;

public final class Predicates {
    private Predicates() {}

    public static <T> Predicate<T> alwaysTrue() {
        return value -> true;
    }

    public static <T> Predicate<T> alwaysFalse() {
        return value -> false;
    }

    public static <T> Predicate<T> notNull() {
        return value -> value != null;
    }
}
