/* fastutil's `Int2ObjectAVLTreeMap` over the JDK's tree: values in key order. See `Int2ObjectMap`. */
package it.unimi.dsi.fastutil.ints;

import java.util.TreeMap;

public final class Int2ObjectAVLTreeMap<V> implements Int2ObjectMap<V> {
    private final TreeMap<Integer, V> values = new TreeMap<>();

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

    @Override
    public V remove(int key) {
        return values.remove(Integer.valueOf(key));
    }

    @Override
    public V computeIfAbsent(int key, Int2ObjectFunction<? extends V> mapping) {
        V value = get(key);
        if (value == null && !containsKey(key)) {
            value = mapping.get(key);
            put(key, value);
        }
        return value;
    }

    @Override
    public boolean isEmpty() {
        return values.isEmpty();
    }

    @Override
    public void clear() {
        values.clear();
    }

    @Override
    public java.util.Collection<V> values() {
        return values.values();
    }
}
