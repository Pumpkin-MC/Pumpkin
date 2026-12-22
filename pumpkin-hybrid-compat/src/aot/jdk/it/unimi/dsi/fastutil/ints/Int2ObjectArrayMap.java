/* See `Int2ObjectMap`. shortcut: hashed, not an array; the order is never read. */
package it.unimi.dsi.fastutil.ints;

import java.util.HashMap;

public final class Int2ObjectArrayMap<V> implements Int2ObjectMap<V> {
    private final HashMap<Integer, V> values = new HashMap<>();

    @Override
    public V get(int key) {
        return values.get(Integer.valueOf(key));
    }

    @Override
    public V put(int key, V value) {
        return values.put(Integer.valueOf(key), value);
    }

    @Override
    public boolean containsKey(int key) {
        return values.containsKey(Integer.valueOf(key));
    }

    @Override
    public int size() {
        return values.size();
    }
}
