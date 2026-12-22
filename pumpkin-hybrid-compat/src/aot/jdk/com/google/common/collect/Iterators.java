/* Guava's `Iterators` for the general frontend. Compiled into `library/`. */
package com.google.common.collect;

import com.google.common.base.Function;
import java.util.Iterator;

public final class Iterators {
    private Iterators() {}

    public static <F, T> Iterator<T> transform(Iterator<F> from, Function<? super F, ? extends T> function) {
        return new Transformed<>(from, function);
    }

    @SafeVarargs
    public static <T> UnmodifiableIterator<T> forArray(T... elements) {
        return new Kept<>(elements, elements.length);
    }

    /** shortcut: read to the end first, not as it goes; walk it lazily for an endless source. */
    public static <T> UnmodifiableIterator<T> filter(Iterator<T> from, com.google.common.base.Predicate<? super T> predicate) {
        java.util.ArrayList<Object> kept = new java.util.ArrayList<>();
        while (from.hasNext()) {
            T element = from.next();
            if (predicate.apply(element)) {
                kept.add(element);
            }
        }
        Object[] elements = new Object[kept.size()];
        for (int i = 0; i < elements.length; i++) {
            elements[i] = kept.get(i);
        }
        return new Kept<>(elements, elements.length);
    }

    private static final class Kept<T> extends UnmodifiableIterator<T> {
        private final Object[] elements;
        private final int size;
        private int next;

        Kept(Object[] elements, int size) {
            this.elements = elements;
            this.size = size;
        }

        public boolean hasNext() {
            return next < size;
        }

        @SuppressWarnings("unchecked")
        public T next() {
            if (next >= size) {
                throw new java.util.NoSuchElementException();
            }
            return (T) elements[next++];
        }
    }

    private static final class Transformed<F, T> implements Iterator<T> {
        private final Iterator<F> from;
        private final Function<? super F, ? extends T> function;

        Transformed(Iterator<F> from, Function<? super F, ? extends T> function) {
            this.from = from;
            this.function = function;
        }

        public boolean hasNext() {
            return from.hasNext();
        }

        public T next() {
            return function.apply(from.next());
        }

        public void remove() {
            from.remove();
        }
    }
}
