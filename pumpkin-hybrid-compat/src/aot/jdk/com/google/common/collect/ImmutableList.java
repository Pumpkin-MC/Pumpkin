/*
 * Guava's `ImmutableList` for the general frontend: its factories, builder and `List` methods
 * over an array, with Guava's refusal of nulls and of every change. A JAR that brings Guava
 * compiles Guava's own. Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/com/google/common/collect/ImmutableList.java
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.Iterator;
import java.util.List;
import java.util.ListIterator;
import java.util.NoSuchElementException;

public final class ImmutableList<E> implements List<E> {
    private final Object[] elements;

    private ImmutableList(Object[] elements) {
        this.elements = elements;
    }

    private static Object[] checked(Object[] elements) {
        for (int i = 0; i < elements.length; i++) {
            if (elements[i] == null) {
                throw new NullPointerException("at index " + i);
            }
        }
        return elements;
    }

    public static <E> ImmutableList<E> of() {
        return new ImmutableList<>(checked(new Object[] {}));
    }

    public static <E> ImmutableList<E> of(E a) {
        return new ImmutableList<>(checked(new Object[] {a}));
    }

    public static <E> ImmutableList<E> of(E a, E b) {
        return new ImmutableList<>(checked(new Object[] {a, b}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c) {
        return new ImmutableList<>(checked(new Object[] {a, b, c}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e, f}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f, E g) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e, f, g}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f, E g, E h) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e, f, g, h}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f, E g, E h, E i) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e, f, g, h, i}));
    }

    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f, E g, E h, E i, E j) {
        return new ImmutableList<>(checked(new Object[] {a, b, c, d, e, f, g, h, i, j}));
    }

    @SafeVarargs
    public static <E> ImmutableList<E> of(E a, E b, E c, E d, E e, E f, E g, E h, E i, E j, E k, E l, E... others) {
        Object[] all = new Object[12 + others.length];
        Object[] first = {a, b, c, d, e, f, g, h, i, j, k, l};
        for (int n = 0; n < 12; n++) {
            all[n] = first[n];
        }
        for (int n = 0; n < others.length; n++) {
            all[12 + n] = others[n];
        }
        return new ImmutableList<>(checked(all));
    }

    public static <E> ImmutableList<E> copyOf(Collection<? extends E> collection) {
        if (collection instanceof ImmutableList<? extends E> list) {
            @SuppressWarnings("unchecked")
            ImmutableList<E> same = (ImmutableList<E>) list;
            return same;
        }
        Object[] copy = new Object[collection.size()];
        int at = 0;
        for (Object element : collection) {
            copy[at++] = element;
        }
        return new ImmutableList<>(checked(copy));
    }

    public static <E> ImmutableList<E> copyOf(Iterable<? extends E> iterable) {
        if (iterable instanceof Collection<? extends E> collection) {
            return copyOf(collection);
        }
        Builder<E> builder = new Builder<>();
        for (E element : iterable) {
            builder.add(element);
        }
        return builder.build();
    }

    public static <E> ImmutableList<E> copyOf(E[] elements) {
        Object[] copy = new Object[elements.length];
        for (int i = 0; i < elements.length; i++) {
            copy[i] = elements[i];
        }
        return new ImmutableList<>(checked(copy));
    }

    public static <E> Builder<E> builder() {
        return new Builder<>();
    }

    public static <E> Builder<E> builderWithExpectedSize(int size) {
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

        public ImmutableList<E> build() {
            Object[] built = new Object[size];
            for (int i = 0; i < size; i++) {
                built[i] = elements[i];
            }
            return new ImmutableList<>(built);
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
    @SuppressWarnings("unchecked")
    public E get(int index) {
        if (index < 0 || index >= elements.length) {
            throw new IndexOutOfBoundsException("index (" + index + ") must be less than size (" + elements.length + ")");
        }
        return (E) elements[index];
    }

    @Override
    public int indexOf(Object object) {
        if (object == null) {
            return -1;
        }
        for (int i = 0; i < elements.length; i++) {
            if (object.equals(elements[i])) {
                return i;
            }
        }
        return -1;
    }

    @Override
    public int lastIndexOf(Object object) {
        if (object == null) {
            return -1;
        }
        for (int i = elements.length - 1; i >= 0; i--) {
            if (object.equals(elements[i])) {
                return i;
            }
        }
        return -1;
    }

    @Override
    public boolean contains(Object object) {
        return indexOf(object) >= 0;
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
        return new Cursor<>(this, 0);
    }

    @Override
    public ListIterator<E> listIterator() {
        return listIterator(0);
    }

    @Override
    public ListIterator<E> listIterator(int start) {
        if (start < 0 || start > elements.length) {
            throw new IndexOutOfBoundsException("index (" + start + ") must not be greater than size (" + elements.length + ")");
        }
        return new Cursor<>(this, start);
    }

    private static final class Cursor<E> extends UnmodifiableIterator<E> implements ListIterator<E> {
        private final ImmutableList<E> list;
        private int next;

        Cursor(ImmutableList<E> list, int next) {
            this.list = list;
            this.next = next;
        }

        public boolean hasNext() { return next < list.elements.length; }
        public E next() {
            if (!hasNext()) {
                throw new NoSuchElementException();
            }
            return list.get(next++);
        }
        public boolean hasPrevious() { return next > 0; }
        public E previous() {
            if (!hasPrevious()) {
                throw new NoSuchElementException();
            }
            return list.get(--next);
        }
        public int nextIndex() { return next; }
        public int previousIndex() { return next - 1; }
        public void set(E element) { throw new UnsupportedOperationException(); }
        public void add(E element) { throw new UnsupportedOperationException(); }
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

    @Override
    public ImmutableList<E> subList(int from, int to) {
        if (from < 0 || to > elements.length || from > to) {
            throw new IndexOutOfBoundsException();
        }
        Object[] part = new Object[to - from];
        for (int i = from; i < to; i++) {
            part[i - from] = elements[i];
        }
        return new ImmutableList<>(part);
    }

    @Override
    public boolean equals(Object other) {
        if (other == this) {
            return true;
        }
        if (!(other instanceof List<?> list) || list.size() != elements.length) {
            return false;
        }
        Iterator<?> them = list.iterator();
        for (Object element : elements) {
            if (!element.equals(them.next())) {
                return false;
            }
        }
        return true;
    }

    @Override
    public int hashCode() {
        int hash = 1;
        for (Object element : elements) {
            hash = 31 * hash + element.hashCode();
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
    @Override public boolean addAll(int index, Collection<? extends E> collection) { throw refused(); }
    @Override public boolean removeAll(Collection<?> collection) { throw refused(); }
    @Override public boolean retainAll(Collection<?> collection) { throw refused(); }
    @Override public void clear() { throw refused(); }
    @Override public E set(int index, E element) { throw refused(); }
    @Override public void add(int index, E element) { throw refused(); }
    @Override public E remove(int index) { throw refused(); }
}
