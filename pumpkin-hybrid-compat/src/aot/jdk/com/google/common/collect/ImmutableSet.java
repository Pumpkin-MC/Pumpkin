/*
 * Guava's `ImmutableSet` for the general frontend: its factories, builder and `Set` methods
 * over an array in insertion order, without duplicates, with Guava's refusal of nulls and of
 * every change. A JAR that brings Guava compiles Guava's own. Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/com/google/common/collect/ImmutableSet.java
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.NoSuchElementException;
import java.util.Set;

public final class ImmutableSet<E> implements Set<E> {
    private final Object[] elements;

    private ImmutableSet(Object[] elements) {
        this.elements = elements;
    }

    /** The distinct elements in first-seen order; Guava refuses `null`. */
    private static Object[] distinct(Object[] elements) {
        Object[] kept = new Object[elements.length];
        int size = 0;
        for (int i = 0; i < elements.length; i++) {
            Object element = elements[i];
            if (element == null) {
                throw new NullPointerException("at index " + i);
            }
            boolean seen = false;
            for (int j = 0; j < size; j++) {
                if (element.equals(kept[j])) {
                    seen = true;
                    break;
                }
            }
            if (!seen) {
                kept[size++] = element;
            }
        }
        Object[] built = new Object[size];
        for (int i = 0; i < size; i++) {
            built[i] = kept[i];
        }
        return built;
    }

    public static <E> ImmutableSet<E> of() {
        return new ImmutableSet<>(new Object[] {});
    }

    public static <E> ImmutableSet<E> of(E a) {
        return new ImmutableSet<>(distinct(new Object[] {a}));
    }

    public static <E> ImmutableSet<E> of(E a, E b) {
        return new ImmutableSet<>(distinct(new Object[] {a, b}));
    }

    public static <E> ImmutableSet<E> of(E a, E b, E c) {
        return new ImmutableSet<>(distinct(new Object[] {a, b, c}));
    }

    public static <E> ImmutableSet<E> of(E a, E b, E c, E d) {
        return new ImmutableSet<>(distinct(new Object[] {a, b, c, d}));
    }

    public static <E> ImmutableSet<E> of(E a, E b, E c, E d, E e) {
        return new ImmutableSet<>(distinct(new Object[] {a, b, c, d, e}));
    }

    @SafeVarargs
    public static <E> ImmutableSet<E> of(E a, E b, E c, E d, E e, E f, E... others) {
        Object[] all = new Object[6 + others.length];
        Object[] first = {a, b, c, d, e, f};
        for (int n = 0; n < 6; n++) {
            all[n] = first[n];
        }
        for (int n = 0; n < others.length; n++) {
            all[6 + n] = others[n];
        }
        return new ImmutableSet<>(distinct(all));
    }

    public static <E> ImmutableSet<E> copyOf(Collection<? extends E> collection) {
        if (collection instanceof ImmutableSet<? extends E> set) {
            @SuppressWarnings("unchecked")
            ImmutableSet<E> same = (ImmutableSet<E>) set;
            return same;
        }
        Object[] copy = new Object[collection.size()];
        int at = 0;
        for (Object element : collection) {
            copy[at++] = element;
        }
        return new ImmutableSet<>(distinct(copy));
    }

    public static <E> ImmutableSet<E> copyOf(Iterable<? extends E> iterable) {
        if (iterable instanceof Collection<? extends E> collection) {
            return copyOf(collection);
        }
        Builder<E> builder = new Builder<>();
        for (E element : iterable) {
            builder.add(element);
        }
        return builder.build();
    }

    public static <E> ImmutableSet<E> copyOf(E[] elements) {
        Object[] copy = new Object[elements.length];
        for (int i = 0; i < elements.length; i++) {
            copy[i] = elements[i];
        }
        return new ImmutableSet<>(distinct(copy));
    }

    public static <E> Builder<E> builder() {
        return new Builder<>();
    }

    public static final class Builder<E> {
        private Object[] elements = new Object[4];
        private int size;

        public Builder() {}

        public Builder<E> add(E element) {
            if (element == null) {
                throw new NullPointerException("at index " + size);
            }
            if (size == elements.length) {
                Object[] grown = new Object[size * 2];
                for (int i = 0; i < size; i++) {
                    grown[i] = elements[i];
                }
                elements = grown;
            }
            elements[size++] = element;
            return this;
        }

        @SafeVarargs
        public final Builder<E> add(E... elements) {
            for (E element : elements) {
                add(element);
            }
            return this;
        }

        public Builder<E> addAll(Iterable<? extends E> elements) {
            for (E element : elements) {
                add(element);
            }
            return this;
        }

        public ImmutableSet<E> build() {
            Object[] built = new Object[size];
            for (int i = 0; i < size; i++) {
                built[i] = elements[i];
            }
            return new ImmutableSet<>(distinct(built));
        }
    }

    @Override
    public int size() {
        return elements.length;
    }

    @Override
    public boolean isEmpty() {
        return elements.length == 0;
    }

    @Override
    public boolean contains(Object object) {
        if (object == null) {
            return false;
        }
        for (Object element : elements) {
            if (object.equals(element)) {
                return true;
            }
        }
        return false;
    }

    @Override
    public boolean containsAll(Collection<?> collection) {
        for (Object object : collection) {
            if (!contains(object)) {
                return false;
            }
        }
        return true;
    }

    /** Guava's own type: callers compiled against Guava name `UnmodifiableIterator`. */
    @Override
    public UnmodifiableIterator<E> iterator() {
        return new Cursor<>(elements);
    }

    private static final class Cursor<E> extends UnmodifiableIterator<E> {
        private final Object[] elements;
        private int next;

        Cursor(Object[] elements) {
            this.elements = elements;
        }

        public boolean hasNext() {
            return next < elements.length;
        }

        @SuppressWarnings("unchecked")
        public E next() {
            if (next >= elements.length) {
                throw new NoSuchElementException();
            }
            return (E) elements[next++];
        }
    }

    @Override
    public Object[] toArray() {
        Object[] copy = new Object[elements.length];
        for (int i = 0; i < elements.length; i++) {
            copy[i] = elements[i];
        }
        return copy;
    }

    @Override
    public <T> T[] toArray(T[] array) {
        // Unmodelled: the array's type needs reflection, so the call reports `UNSUPPORTED`.
        Runtime.getRuntime();
        return array;
    }

    /** `Set.equals`: a set of the same size that has every element. */
    @Override
    public boolean equals(Object other) {
        if (other == this) {
            return true;
        }
        if (!(other instanceof Set<?> set) || set.size() != elements.length) {
            return false;
        }
        for (Object element : elements) {
            if (!set.contains(element)) {
                return false;
            }
        }
        return true;
    }

    /** `Set.hashCode`: the sum of the elements' hashes. */
    @Override
    public int hashCode() {
        int hash = 0;
        for (Object element : elements) {
            hash += element.hashCode();
        }
        return hash;
    }

    @Override
    public String toString() {
        StringBuilder text = new StringBuilder("[");
        for (int i = 0; i < elements.length; i++) {
            if (i > 0) {
                text.append(", ");
            }
            text.append(String.valueOf(elements[i]));
        }
        return text.append(']').toString();
    }

    private static UnsupportedOperationException refused() {
        return new UnsupportedOperationException();
    }

    @Override public boolean add(E element) { throw refused(); }
    @Override public boolean remove(Object object) { throw refused(); }
    @Override public boolean addAll(Collection<? extends E> collection) { throw refused(); }
    @Override public boolean removeAll(Collection<?> collection) { throw refused(); }
    @Override public boolean retainAll(Collection<?> collection) { throw refused(); }
    @Override public void clear() { throw refused(); }
}
