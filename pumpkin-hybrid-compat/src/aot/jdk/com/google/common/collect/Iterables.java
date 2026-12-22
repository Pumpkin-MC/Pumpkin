/* Guava's `Iterables`. shortcut: `concat` and `filter` copy, not live views; model the view when a mod changes the source while it reads. Compiled into `library/`. */
package com.google.common.collect;

import com.google.common.base.Predicate;
import java.util.ArrayList;

public final class Iterables {
    private Iterables() {}

    public static <T> Iterable<T> concat(Iterable<? extends T> a, Iterable<? extends T> b) {
        ArrayList<T> all = new ArrayList<>();
        for (T element : a) {
            all.add(element);
        }
        for (T element : b) {
            all.add(element);
        }
        return all;
    }

    public static <T> Iterable<T> filter(Iterable<T> from, Predicate<? super T> predicate) {
        ArrayList<T> kept = new ArrayList<>();
        for (T element : from) {
            if (predicate.apply(element)) {
                kept.add(element);
            }
        }
        return kept;
    }
}
