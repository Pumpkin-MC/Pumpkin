/* See `Object2IntMap`. shortcut: hashed, not an array; the order is never read. */
package it.unimi.dsi.fastutil.objects;

import java.util.HashMap;

public final class Object2IntArrayMap<K> implements Object2IntMap<K> {
    private final HashMap<Object, Integer> values = new HashMap<>();
    private int missing;

    @Override
    public int getInt(Object key) {
        Integer value = values.get(key);
        return value == null ? missing : value.intValue();
    }

    @Override
    public int put(K key, int value) {
        int previous = getInt(key);
        values.put(key, Integer.valueOf(value));
        return previous;
    }

    @Override
    public boolean containsKey(Object key) {
        return values.containsKey(key);
    }

    @Override
    public int size() {
        return values.size();
    }

    @Override
    public void defaultReturnValue(int value) {
        missing = value;
    }
}
