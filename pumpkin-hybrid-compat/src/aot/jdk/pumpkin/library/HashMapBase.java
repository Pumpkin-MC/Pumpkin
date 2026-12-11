/*
 * The superclass of a mod's class that extends `java.util.HashMap`, which the frontend models
 * natively and so cannot extend: a plain map implementing `Map`, whose entries a modelled
 * `HashMap` keeps (`mixins::collection_bases`).
 * shortcut: `instanceof HashMap` and `AbstractMap` are false for the mod's objects, and the
 * constructors' capacities and load factors are ignored; model them when a mod depends on either.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/HashMapBase.java
 */
package pumpkin.library;

import java.util.Collection;
import java.util.HashMap;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

public class HashMapBase<K, V> implements Map<K, V> {
    private final HashMap<K, V> entries = new HashMap<>();

    public HashMapBase() {}

    public HashMapBase(int capacity) {}

    public HashMapBase(int capacity, float loadFactor) {}

    /** As the JDK's: each entry through `put`, which the mod's class may override. */
    public HashMapBase(Map<? extends K, ? extends V> m) {
        putAll(m);
    }

    public int size() {
        return entries.size();
    }

    public boolean isEmpty() {
        return entries.isEmpty();
    }

    public boolean containsKey(Object key) {
        return entries.containsKey(key);
    }

    public boolean containsValue(Object value) {
        return entries.containsValue(value);
    }

    public V get(Object key) {
        return entries.get(key);
    }

    public V getOrDefault(Object key, V defaultValue) {
        return entries.getOrDefault(key, defaultValue);
    }

    public V put(K key, V value) {
        return entries.put(key, value);
    }

    public V putIfAbsent(K key, V value) {
        V v = entries.get(key);
        if (v == null && !entries.containsKey(key)) {
            return entries.put(key, value);
        }
        return v;
    }

    public V remove(Object key) {
        return entries.remove(key);
    }

    public boolean remove(Object key, Object value) {
        Object cur = entries.get(key);
        if (!Objects.equals(cur, value) || (cur == null && !entries.containsKey(key))) {
            return false;
        }
        entries.remove(key);
        return true;
    }

    public boolean replace(K key, V oldValue, V newValue) {
        Object cur = entries.get(key);
        if (!Objects.equals(cur, oldValue) || (cur == null && !entries.containsKey(key))) {
            return false;
        }
        entries.put(key, newValue);
        return true;
    }

    public V replace(K key, V value) {
        if (entries.containsKey(key) || entries.get(key) != null) {
            return entries.put(key, value);
        }
        return null;
    }

    public void putAll(Map<? extends K, ? extends V> m) {
        for (Map.Entry<? extends K, ? extends V> entry : m.entrySet()) {
            put(entry.getKey(), entry.getValue());
        }
    }

    public void clear() {
        entries.clear();
    }

    public Set<K> keySet() {
        return entries.keySet();
    }

    public Collection<V> values() {
        return entries.values();
    }

    public Set<Map.Entry<K, V>> entrySet() {
        return entries.entrySet();
    }

    public boolean equals(Object o) {
        if (o == this) {
            return true;
        }
        if (!(o instanceof Map<?, ?> other) || other.size() != size()) {
            return false;
        }
        for (Map.Entry<K, V> entry : entrySet()) {
            K key = entry.getKey();
            V value = entry.getValue();
            if (value == null) {
                if (!(other.get(key) == null && other.containsKey(key))) {
                    return false;
                }
            } else if (!value.equals(other.get(key))) {
                return false;
            }
        }
        return true;
    }

    public int hashCode() {
        int h = 0;
        for (Map.Entry<K, V> entry : entrySet()) {
            h += Objects.hashCode(entry.getKey()) ^ Objects.hashCode(entry.getValue());
        }
        return h;
    }
}
