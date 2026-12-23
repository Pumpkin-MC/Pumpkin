/* See `IntSet`. Linear probing over a power of two. Compiled into `library/`. */
package it.unimi.dsi.fastutil.ints;

public class IntOpenHashSet implements IntSet {
    private int[] keys = new int[16];
    private boolean[] used = new boolean[16];
    private int size;

    public IntOpenHashSet() {}

    public IntOpenHashSet(int expected) {}

    /** The value's slot, or the free one where it goes. */
    private int slot(int value) {
        int hash = value * 0x9E3779B9;
        int at = (hash ^ hash >>> 16) & keys.length - 1;
        while (used[at] && keys[at] != value) {
            at = at + 1 & keys.length - 1;
        }
        return at;
    }

    @Override
    public boolean add(int value) {
        int at = slot(value);
        if (used[at]) {
            return false;
        }
        keys[at] = value;
        used[at] = true;
        if (++size * 2 > keys.length) {
            rebuild(keys.length * 2);
        }
        return true;
    }

    @Override
    public boolean contains(int value) {
        return used[slot(value)];
    }

    @Override
    public boolean remove(int value) {
        int at = slot(value);
        if (!used[at]) {
            return false;
        }
        used[at] = false;
        rebuild(keys.length);
        return true;
    }

    private void rebuild(int length) {
        int[] oldKeys = keys;
        boolean[] oldUsed = used;
        keys = new int[length];
        used = new boolean[length];
        size = 0;
        for (int i = 0; i < oldKeys.length; i++) {
            if (oldUsed[i]) {
                int at = slot(oldKeys[i]);
                keys[at] = oldKeys[i];
                used[at] = true;
                size++;
            }
        }
    }

    @Override
    public void clear() {
        for (int i = 0; i < used.length; i++) {
            used[i] = false;
        }
        size = 0;
    }

    @Override
    public int size() {
        return size;
    }

    @Override
    public boolean isEmpty() {
        return size == 0;
    }
}
