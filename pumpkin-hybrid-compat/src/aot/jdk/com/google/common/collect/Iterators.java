/* Guava's `Iterators` for the general frontend. Compiled into `library/`. */
package com.google.common.collect;

import com.google.common.base.Function;
import java.util.Iterator;

public final class Iterators {
    private Iterators() {}

    public static <F, T> Iterator<T> transform(Iterator<F> from, Function<? super F, ? extends T> function) {
        return new Transformed<>(from, function);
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
