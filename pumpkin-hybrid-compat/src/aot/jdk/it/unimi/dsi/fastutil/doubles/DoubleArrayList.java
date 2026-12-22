/* See `DoubleList`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.doubles;

public final class DoubleArrayList extends AbstractDoubleList {
    private double[] values;
    private int size;

    public DoubleArrayList() {
        values = new double[10];
    }

    public DoubleArrayList(int capacity) {
        values = new double[capacity];
    }

    public DoubleArrayList(double[] from) {
        values = new double[from.length];
        size = from.length;
        for (int i = 0; i < size; i++) {
            values[i] = from[i];
        }
    }

    private DoubleArrayList(double[] values, int size) {
        this.values = values;
        this.size = size;
    }

    public static DoubleArrayList wrap(double[] values) {
        return wrap(values, values.length);
    }

    /** The array itself, not a copy, as fastutil's. */
    public static DoubleArrayList wrap(double[] values, int size) {
        if (size > values.length) {
            throw new IllegalArgumentException(
                    "The specified length (" + size + ") is greater than the array size (" + values.length + ")");
        }
        return new DoubleArrayList(values, size);
    }

    @Override
    public double getDouble(int index) {
        if (index >= size) {
            throw new IndexOutOfBoundsException("Index (" + index + ") is greater than or equal to list size (" + size + ")");
        }
        return values[index];
    }

    @Override
    public int size() {
        return size;
    }

    @Override
    public boolean add(double value) {
        if (size == values.length) {
            double[] grown = new double[size == 0 ? 10 : size * 2];
            for (int i = 0; i < size; i++) {
                grown[i] = values[i];
            }
            values = grown;
        }
        values[size++] = value;
        return true;
    }
}
