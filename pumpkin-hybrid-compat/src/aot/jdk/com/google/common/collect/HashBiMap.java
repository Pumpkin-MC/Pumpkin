/*
 * Guava's `HashBiMap`: two hash maps kept in step, one each way; a value already mapped from
 * another key is refused (`put`) or moved (`forcePut`), as Guava does. Compiled into `library/`
 * with the other Guava models.
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.HashMap;
import java.util.Map;
import java.util.Objects;
import java.util.Set;

public final class HashBiMap<K, V> implements BiMap<K, V> {
    private final HashMap<K, V> forward;
    private final HashMap<V, K> backward;
    private HashBiMap<V, K> inverse;

    private HashBiMap(HashMap<K, V> forward, HashMap<V, K> backward) {
        this.forward = forward;
        this.backward = backward;
    }

    public static <K, V> HashBiMap<K, V> create() {
        return new HashBiMap<>(new HashMap<>(), new HashMap<>());
    }

    public static <K, V> HashBiMap<K, V> create(int expectedSize) {
        return create();
    }

    public int size() { return forward.size(); }
    public boolean isEmpty() { return forward.isEmpty(); }
    public boolean containsKey(Object key) { return forward.containsKey(key); }
    public boolean containsValue(Object value) { return backward.containsKey(value); }
    public V get(Object key) { return forward.get(key); }

    private V put(K key, V value, boolean force) {
        if (forward.containsKey(key) && Objects.equals(forward.get(key), value)) {
            return value;
        }
        if (backward.containsKey(value)) {
            if (!force) {
                throw new IllegalArgumentException("value already present: " + value);
            }
            forward.remove(backward.remove(value));
        }
        V old = forward.put(key, value);
        if (old != null) {
            backward.remove(old);
        }
        backward.put(value, key);
        return old;
    }

    public V put(K key, V value) { return put(key, value, false); }
    public V forcePut(K key, V value) { return put(key, value, true); }

    public V remove(Object key) {
        if (!forward.containsKey(key)) {
            return null;
        }
        V value = forward.remove(key);
        backward.remove(value);
        return value;
    }

    public void putAll(Map<? extends K, ? extends V> map) {
        for (Map.Entry<? extends K, ? extends V> entry : map.entrySet()) {
            put(entry.getKey(), entry.getValue());
        }
    }

    public void clear() {
        forward.clear();
        backward.clear();
    }

    public BiMap<V, K> inverse() {
        if (inverse == null) {
            inverse = new HashBiMap<>(backward, forward);
            inverse.inverse = this;
        }
        return inverse;
    }

    // shortcut: the views are the forward map's own, so removing through them leaves the inverse
    // stale; upgrade when a mod removes through a view.
    public Set<K> keySet() { return forward.keySet(); }
    public Set<V> values() { return backward.keySet(); }
    public Set<Map.Entry<K, V>> entrySet() { return forward.entrySet(); }

    public boolean equals(Object other) { return other == this || forward.equals(other); }
    public int hashCode() { return forward.hashCode(); }
    public String toString() { return forward.toString(); }
}
