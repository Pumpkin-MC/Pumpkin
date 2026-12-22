/*
 * fastutil's `ByteArrayList` for the general frontend: what Minecraft's `NbtOps` collects a list
 * of numbers in. Compiled into `library/`.
 * shortcut: not a `java.util.List`; make it one when a mod passes it as a collection.
 */
package it.unimi.dsi.fastutil.bytes;

public final class ByteArrayList {
    private byte[] values = new byte[10];
    private int size;

    public ByteArrayList() {}

    private void reserve(int capacity) {
        if (capacity > values.length) {
            byte[] grown = new byte[capacity > values.length * 2 ? capacity : values.length * 2];
            for (int i = 0; i < size; i++) {
                grown[i] = values[i];
            }
            values = grown;
        }
    }

    public boolean add(byte value) {
        reserve(size + 1);
        values[size++] = value;
        return true;
    }

    public void addElements(int index, byte[] added) {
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

    public byte getByte(int index) {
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
    public byte[] elements() {
        return values;
    }

    public byte[] toByteArray() {
        byte[] copy = new byte[size];
        for (int i = 0; i < size; i++) {
            copy[i] = values[i];
        }
        return copy;
    }

    public void forEach(ByteConsumer action) {
        for (int i = 0; i < size; i++) {
            action.accept(values[i]);
        }
    }
}
