/*
 * Guava's `ArrayListMultimap`: a list of values per key, keys in insertion order. Compiled into
 * `library/` with the other Guava models.
 */
package com.google.common.collect;

import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

public final class ArrayListMultimap<K, V> implements Multimap<K, V> {
    private final LinkedHashMap<K, Collection<V>> map = new LinkedHashMap<>();

    private ArrayListMultimap() {}

    public static <K, V> ArrayListMultimap<K, V> create() {
        return new ArrayListMultimap<>();
    }

    public int size() {
        int size = 0;
        for (Collection<V> values : map.values()) {
            size += values.size();
        }
        return size;
    }

    public boolean isEmpty() { return map.isEmpty(); }
    public boolean containsKey(Object key) { return map.containsKey(key); }

    public boolean containsValue(Object value) {
        for (Collection<V> values : map.values()) {
            if (values.contains(value)) {
                return true;
            }
        }
        return false;
    }

    public boolean put(K key, V value) {
        Collection<V> values = map.get(key);
        if (values == null) {
            values = new ArrayList<>();
            map.put(key, values);
        }
        return values.add(value);
    }

    public boolean remove(Object key, Object value) {
        Collection<V> values = map.get(key);
        if (values == null || !values.remove(value)) {
            return false;
        }
        if (values.isEmpty()) {
            map.remove(key);
        }
        return true;
    }

    public Collection<V> removeAll(Object key) {
        Collection<V> values = map.remove(key);
        return values == null ? new ArrayList<>() : values;
    }

    public void clear() { map.clear(); }

    // shortcut: an absent key's list is a new one that writes do not reach; Guava's view adds
    // the key. Upgrade when a mod adds through `get(key)`.
    public List<V> get(K key) {
        Collection<V> values = map.get(key);
        return values == null ? new ArrayList<>() : (List<V>) values;
    }

    public Set<K> keySet() { return map.keySet(); }

    public Collection<V> values() {
        ArrayList<V> all = new ArrayList<>();
        for (Collection<V> values : map.values()) {
            all.addAll(values);
        }
        return all;
    }

    public Map<K, Collection<V>> asMap() { return map; }

    public String toString() { return map.toString(); }
}
