/* See `FloatSet`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.floats;

public final class FloatArraySet implements FloatSet {
    private float[] values;
    private int size;

    public FloatArraySet(int capacity) {
        values = new float[capacity];
    }

    @Override
    public boolean contains(float value) {
        for (int i = 0; i < size; i++) {
            if (Float.floatToIntBits(values[i]) == Float.floatToIntBits(value)) {
                return true;
            }
        }
        return false;
    }

    @Override
    public boolean add(float value) {
        if (contains(value)) {
            return false;
        }
        if (size == values.length) {
            values = copy(size == 0 ? 2 : size * 2);
        }
        values[size++] = value;
        return true;
    }

    @Override
    public int size() {
        return size;
    }

    @Override
    public float[] toFloatArray() {
        return copy(size);
    }

    private float[] copy(int length) {
        float[] copy = new float[length];
        for (int i = 0; i < size; i++) {
            copy[i] = values[i];
        }
        return copy;
    }
}
