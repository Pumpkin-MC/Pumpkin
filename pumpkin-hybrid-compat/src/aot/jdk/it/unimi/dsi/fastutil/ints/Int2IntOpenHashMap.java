/*
 * fastutil's `Int2IntOpenHashMap`. Compiled into `library/`.
 * shortcut: two arrays searched in order, for an inventory's few items; hash them when a mod
 * keeps many.
 */
package it.unimi.dsi.fastutil.ints;

public class Int2IntOpenHashMap implements Int2IntMap {
    private final IntArrayList keys = new IntArrayList();
    private final IntArrayList values = new IntArrayList();

    public Int2IntOpenHashMap() {}

    private int at(int key) {
        for (int i = 0; i < keys.size(); i++) {
            if (keys.getInt(i) == key) {
                return i;
            }
        }
        return -1;
    }

    @Override
    public int get(int key) {
        int at = at(key);
        return at < 0 ? 0 : values.getInt(at);
    }

    @Override
    public int put(int key, int value) {
        int at = at(key);
        if (at >= 0) {
            return values.set(at, value);
        }
        keys.add(key);
        values.add(value);
        return 0;
    }

    @Override
    public void clear() {
        keys.clear();
        values.clear();
    }
}
