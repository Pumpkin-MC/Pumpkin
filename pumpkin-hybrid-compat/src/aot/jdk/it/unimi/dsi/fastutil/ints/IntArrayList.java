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
}
