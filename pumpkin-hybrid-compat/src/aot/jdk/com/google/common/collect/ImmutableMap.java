/*
 * Guava's `ImmutableMap` for the general frontend: its factories and builder over a map in insertion
 * order, with Guava's refusal of nulls, duplicate keys and every change. Compiled into
 * `library/` with the other Guava models.
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

public final class ImmutableMap<K, V> implements Map<K, V> {
    private final LinkedHashMap<K, V> map;

    private ImmutableMap(LinkedHashMap<K, V> map) {
        this.map = map;
    }

    @SuppressWarnings("unchecked")
    private static <K, V> ImmutableMap<K, V> of(Object[] pairs) {
        LinkedHashMap<K, V> map = new LinkedHashMap<>();
        for (int i = 0; i < pairs.length; i += 2) {
            if (pairs[i] == null || pairs[i + 1] == null) {
                throw new NullPointerException("null key or value");
            }
            if (map.containsKey(pairs[i])) {
                throw new IllegalArgumentException("Multiple entries with same key: " + pairs[i]);
            }
            map.put((K) pairs[i], (V) pairs[i + 1]);
        }
        return new ImmutableMap<>(map);
    }

    public static <K, V> ImmutableMap<K, V> of() { return of(new Object[] {}); }
    public static <K, V> ImmutableMap<K, V> of(K k1, V v1) { return of(new Object[] {k1, v1}); }
    public static <K, V> ImmutableMap<K, V> of(K k1, V v1, K k2, V v2) { return of(new Object[] {k1, v1, k2, v2}); }
    public static <K, V> ImmutableMap<K, V> of(K k1, V v1, K k2, V v2, K k3, V v3) {
        return of(new Object[] {k1, v1, k2, v2, k3, v3});
    }
    public static <K, V> ImmutableMap<K, V> of(K k1, V v1, K k2, V v2, K k3, V v3, K k4, V v4) {
        return of(new Object[] {k1, v1, k2, v2, k3, v3, k4, v4});
    }
    public static <K, V> ImmutableMap<K, V> of(K k1, V v1, K k2, V v2, K k3, V v3, K k4, V v4, K k5, V v5) {
        return of(new Object[] {k1, v1, k2, v2, k3, v3, k4, v4, k5, v5});
    }

    public static <K, V> ImmutableMap<K, V> copyOf(Map<? extends K, ? extends V> source) {
        Object[] pairs = new Object[source.size() * 2];
        int at = 0;
        for (Map.Entry<? extends K, ? extends V> entry : source.entrySet()) {
            pairs[at++] = entry.getKey();
            pairs[at++] = entry.getValue();
        }
        return of(pairs);
    }

    public static <K, V> Builder<K, V> builder() { return new Builder<>(); }
    public static <K, V> Builder<K, V> builderWithExpectedSize(int size) { return new Builder<>(); }

    public static class Builder<K, V> {
        private final java.util.ArrayList<Object> pairs = new java.util.ArrayList<>();

        public Builder() {}

        public Builder<K, V> put(K key, V value) {
            if (key == null || value == null) {
                throw new NullPointerException("null key or value");
            }
            pairs.add(key);
            pairs.add(value);
            return this;
        }

        public Builder<K, V> put(Map.Entry<? extends K, ? extends V> entry) {
            return put(entry.getKey(), entry.getValue());
        }

        public Builder<K, V> putAll(Map<? extends K, ? extends V> source) {
            for (Map.Entry<? extends K, ? extends V> entry : source.entrySet()) {
                put(entry.getKey(), entry.getValue());
            }
            return this;
        }

        public ImmutableMap<K, V> build() { return buildOrThrow(); }

        public ImmutableMap<K, V> buildOrThrow() {
            Object[] all = new Object[pairs.size()];
            for (int i = 0; i < all.length; i++) {
                all[i] = pairs.get(i);
            }
            return of(all);
        }

        /** A repeated key keeps its first place and its last value. */
        @SuppressWarnings("unchecked")
        public ImmutableMap<K, V> buildKeepingLast() {
            LinkedHashMap<K, V> map = new LinkedHashMap<>();
            for (int i = 0; i < pairs.size(); i += 2) {
                map.put((K) pairs.get(i), (V) pairs.get(i + 1));
            }
            return new ImmutableMap<>(map);
        }
    }

    public int size() { return map.size(); }
    public boolean isEmpty() { return map.isEmpty(); }
    public boolean containsKey(Object key) { return map.containsKey(key); }
    public boolean containsValue(Object value) { return map.containsValue(value); }
    public V get(Object key) { return map.get(key); }
    public V getOrDefault(Object key, V fallback) { return map.containsKey(key) ? map.get(key) : fallback; }
    public Set<K> keySet() { return pumpkin.library.UnmodifiableSet.of(map.keySet()); }
    public Collection<V> values() { return map.values(); }
    public Set<Map.Entry<K, V>> entrySet() { return pumpkin.library.UnmodifiableSet.of(map.entrySet()); }
    public boolean equals(Object other) { return other == this || map.equals(other); }
    public int hashCode() { return map.hashCode(); }
    public String toString() { return map.toString(); }

    public V put(K key, V value) { throw new UnsupportedOperationException(); }
    public V remove(Object key) { throw new UnsupportedOperationException(); }
    public void putAll(Map<? extends K, ? extends V> m) { throw new UnsupportedOperationException(); }
    public void clear() { throw new UnsupportedOperationException(); }
}
