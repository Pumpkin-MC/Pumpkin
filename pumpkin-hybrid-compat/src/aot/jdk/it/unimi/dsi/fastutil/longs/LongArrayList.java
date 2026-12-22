/*
 * fastutil's `LongArrayList` for the general frontend: what Minecraft's `NbtOps` collects a list
 * of numbers in. Compiled into `library/`.
 * shortcut: not a `java.util.List`; make it one when a mod passes it as a collection.
 */
package it.unimi.dsi.fastutil.longs;

public final class LongArrayList {
    private long[] values = new long[10];
    private int size;

    public LongArrayList() {}

    private void reserve(int capacity) {
        if (capacity > values.length) {
            long[] grown = new long[capacity > values.length * 2 ? capacity : values.length * 2];
            for (int i = 0; i < size; i++) {
                grown[i] = values[i];
            }
            values = grown;
        }
    }

    public boolean add(long value) {
        reserve(size + 1);
        values[size++] = value;
        return true;
    }

    public void addElements(int index, long[] added) {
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

    public long getLong(int index) {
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
    public long[] elements() {
        return values;
    }

    public long[] toLongArray() {
        long[] copy = new long[size];
        for (int i = 0; i < size; i++) {
            copy[i] = values[i];
        }
        return copy;
    }

    public void forEach(LongConsumer action) {
        for (int i = 0; i < size; i++) {
            action.accept(values[i]);
        }
    }
}
