/* fastutil's sorted set of numbers, as a sorted array. Compiled into `library/`. */
package it.unimi.dsi.fastutil.ints;

public class IntAVLTreeSet implements IntCollection {
    private final IntArrayList values = new IntArrayList();

    public IntAVLTreeSet() {}

    @Override
    public boolean add(int value) {
        int at = 0;
        while (at < values.size() && values.getInt(at) < value) {
            at++;
        }
        if (at < values.size() && values.getInt(at) == value) {
            return false;
        }
        values.addElements(at, new int[] {value});
        return true;
    }

    @Override
    public boolean addAll(IntCollection added) {
        boolean changed = false;
        for (IntIterator each = added.iterator(); each.hasNext(); ) {
            changed |= add(each.nextInt());
        }
        return changed;
    }

    @Override
    public IntIterator iterator() {
        return values.iterator();
    }

    @Override
    public int[] toIntArray() {
        return values.toIntArray();
    }

    @Override
    public int size() {
        return values.size();
    }

    @Override
    public boolean isEmpty() {
        return values.size() == 0;
    }
}
