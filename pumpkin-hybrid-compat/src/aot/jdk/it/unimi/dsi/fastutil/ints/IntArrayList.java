/*
 * fastutil's `IntArrayList` for the general frontend: what Minecraft's `NbtOps` collects a list
 * of numbers in. Compiled into `library/`.
 * shortcut: not a `java.util.List`; make it one when a mod passes it as a collection.
 */
package it.unimi.dsi.fastutil.ints;

public final class IntArrayList implements IntList {
    private int[] values = new int[10];
    private int size;

    public IntArrayList() {}

    private void reserve(int capacity) {
        if (capacity > values.length) {
            int[] grown = new int[capacity > values.length * 2 ? capacity : values.length * 2];
            for (int i = 0; i < size; i++) {
                grown[i] = values[i];
            }
            values = grown;
        }
    }

    public boolean add(int value) {
        reserve(size + 1);
        values[size++] = value;
        return true;
    }

    public void addElements(int index, int[] added) {
        if (index < 0 || index > size) {
            throw new IndexOutOfBoundsException(Integer.toString(index));
        }
        reserve(size + added.length);
        for (int i = size - 1; i >= index; i--) {
            values[i + added.length] = values[i];
        }
        for (int i = 0; i < added.length; i++) {
            values[index + i] = added[i];
        }
        size += added.length;
    }

    public int set(int index, int value) {
        int old = getInt(index);
        values[index] = value;
        return old;
    }

    public int getInt(int index) {
        if (index < 0 || index >= size) {
            throw new IndexOutOfBoundsException(Integer.toString(index));
        }
        return values[index];
    }

    public int size() {
        return size;
    }

    public void size(int next) {
        reserve(next);
        for (int i = size; i < next; i++) {
            values[i] = 0;
        }
        size = next;
    }

    /** The array behind the list, longer than it. */
    public int[] elements() {
        return values;
    }

    public int[] toIntArray() {
        int[] copy = new int[size];
        for (int i = 0; i < size; i++) {
            copy[i] = values[i];
        }
        return copy;
    }

    public void forEach(IntConsumer action) {
        for (int i = 0; i < size; i++) {
            action.accept(values[i]);
        }
    }

    @Override
    public Integer get(int index) {
        return getInt(index);
    }

    @Override
    public boolean isEmpty() {
        return size == 0;
    }

    @Override
    public void clear() {
        size = 0;
    }

    @Override
    public boolean contains(int value) {
        for (int i = 0; i < size; i++) {
            if (values[i] == value) {
                return true;
            }
        }
        return false;
    }

    @Override
    public int removeInt(int index) {
        int old = getInt(index);
        size--;
        for (int i = index; i < size; i++) {
            values[i] = values[i + 1];
        }
        return old;
    }

    @Override
    public boolean addAll(IntCollection added) {
        addElements(size, added.toIntArray());
        return !added.isEmpty();
    }

    @Override
    public IntListIterator iterator() {
        return new Each(this);
    }

    private static final class Each implements IntListIterator {
        private final IntArrayList of;
        private int next;

        Each(IntArrayList of) {
            this.of = of;
        }

        @Override
        public boolean hasNext() {
            return next < of.size;
        }

        @Override
        public int nextInt() {
            if (next >= of.size) {
                throw new java.util.NoSuchElementException();
            }
            return of.values[next++];
        }

        @Override
        public Integer next() {
            return nextInt();
        }

        @Override
        public void remove() {
            of.removeInt(--next);
        }
    }
}
