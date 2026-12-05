/*
 * Guava's `Sets` factories, as plain `HashSet`s. Compiled into `library/` (as
 * `GuavaSets.class`) with the other Guava models.
 */
package com.google.common.collect;

import java.util.HashSet;

public final class Sets {
    private Sets() {}

    public static <E> HashSet<E> newHashSet() {
        return new HashSet<>();
    }

    public static <E> HashSet<E> newHashSetWithExpectedSize(int size) {
        if (size < 0) {
            throw new IllegalArgumentException("expectedSize cannot be negative but was: " + size);
        }
        return new HashSet<>();
    }
}
