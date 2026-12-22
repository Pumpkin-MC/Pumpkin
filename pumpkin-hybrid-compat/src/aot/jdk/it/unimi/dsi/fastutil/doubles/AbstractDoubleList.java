/* See `DoubleList`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.doubles;

public abstract class AbstractDoubleList implements DoubleList {
    protected AbstractDoubleList() {}

    @Override
    public boolean isEmpty() {
        return size() == 0;
    }

    @Override
    public boolean add(double value) {
        throw new UnsupportedOperationException();
    }

    @Override
    public DoubleListIterator iterator() {
        return new Cursor(this);
    }

    @Override
    public double[] toDoubleArray() {
        double[] values = new double[size()];
        for (int i = 0; i < values.length; i++) {
            values[i] = getDouble(i);
        }
        return values;
    }

    @Override
    public boolean equals(Object other) {
        if (!(other instanceof DoubleList list) || list.size() != size()) {
            return false;
        }
        for (int i = 0; i < size(); i++) {
            if (Double.doubleToLongBits(getDouble(i)) != Double.doubleToLongBits(list.getDouble(i))) {
                return false;
            }
        }
        return true;
    }

    @Override
    public int hashCode() {
        int hash = 1;
        for (int i = 0; i < size(); i++) {
            hash = 31 * hash + Double.hashCode(getDouble(i));
        }
        return hash;
    }

    static final class Cursor implements DoubleListIterator {
        private final DoubleList list;
        private int next;

        Cursor(DoubleList list) {
            this.list = list;
        }

        @Override
        public boolean hasNext() {
            return next < list.size();
        }

        @Override
        public double nextDouble() {
            if (!hasNext()) {
                throw new java.util.NoSuchElementException();
            }
            return list.getDouble(next++);
        }

        @Override
        public Double next() {
            return Double.valueOf(nextDouble());
        }
    }
}
