/*
 * Guava's `Lists` factories: plain `ArrayList`s, and `transform` as a copy. Compiled into
 * `library/` (as `GuavaLists.class`) with the other Guava models.
 */
package com.google.common.collect;

import java.util.ArrayList;
import java.util.Collection;
import java.util.List;

public final class Lists {
    private Lists() {}

    public static <E> ArrayList<E> newArrayList() {
        return new ArrayList<>();
    }

    @SafeVarargs
    public static <E> ArrayList<E> newArrayList(E... elements) {
        ArrayList<E> list = new ArrayList<>(elements.length);
        for (E element : elements) {
            list.add(element);
        }
        return list;
    }

    public static <E> ArrayList<E> newArrayList(Iterable<? extends E> elements) {
        ArrayList<E> list = new ArrayList<>();
        for (E element : elements) {
            list.add(element);
        }
        return list;
    }

    public static <E> ArrayList<E> newArrayListWithCapacity(int capacity) {
        if (capacity < 0) {
            throw new IllegalArgumentException("initialArraySize cannot be negative but was: " + capacity);
        }
        return new ArrayList<>(capacity);
    }

    public static <E> ArrayList<E> newArrayListWithExpectedSize(int size) {
        if (size < 0) {
            throw new IllegalArgumentException("arraySize cannot be negative but was: " + size);
        }
        return new ArrayList<>(size);
    }

    // shortcut: a copy, not Guava's live view; later changes to `from` do not show. Upgrade when
    // a mod reads a transformed list after changing its source.
    public static <F, T> List<T> transform(List<F> from, com.google.common.base.Function<? super F, ? extends T> function) {
        ArrayList<T> list = new ArrayList<>(from.size());
        for (F element : from) {
            list.add(function.apply(element));
        }
        return list;
    }
}
