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

    @SafeVarargs
    public static <E> HashSet<E> newHashSet(E... elements) {
        HashSet<E> set = new HashSet<>();
        for (E element : elements) {
            set.add(element);
        }
        return set;
    }

    public static <E> java.util.LinkedHashSet<E> newLinkedHashSet() {
        return new java.util.LinkedHashSet<>();
    }

    /** Guava's keeps the enum's order; a sorted copy does too. */
    public static <E extends Enum<E>> ImmutableSet<E> immutableEnumSet(Iterable<E> elements) {
        java.util.TreeSet<E> sorted = new java.util.TreeSet<>();
        for (E element : elements) {
            sorted.add(element);
        }
        return ImmutableSet.copyOf(sorted);
    }
}
