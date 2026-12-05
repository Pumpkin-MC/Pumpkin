/*
 * Guava's `CacheBuilder`, with a cache that evicts the oldest entry past its maximum size.
 * Compiled into `library/` with the other Guava models.
 */
package com.google.common.cache;

import java.util.LinkedHashMap;

public final class CacheBuilder<K, V> {
    private long maximumSize = -1;

    private CacheBuilder() {}

    public static CacheBuilder<Object, Object> newBuilder() {
        return new CacheBuilder<>();
    }

    public CacheBuilder<K, V> maximumSize(long maximumSize) {
        if (maximumSize < 0) {
            throw new IllegalArgumentException("maximum size must not be negative");
        }
        this.maximumSize = maximumSize;
        return this;
    }

    @SuppressWarnings("unchecked")
    public <K1 extends K, V1 extends V> LoadingCache<K1, V1> build(CacheLoader<? super K1, V1> loader) {
        return new Cache<>(loader, maximumSize);
    }

    private static final class Cache<K, V> implements LoadingCache<K, V> {
        private final CacheLoader<? super K, V> loader;
        private final long maximumSize;
        // Insertion order: the first key is the one to evict.
        private final LinkedHashMap<K, V> values = new LinkedHashMap<>();

        Cache(CacheLoader<? super K, V> loader, long maximumSize) {
            this.loader = loader;
            this.maximumSize = maximumSize;
        }

        public V get(K key) throws java.util.concurrent.ExecutionException {
            if (values.containsKey(key)) {
                return values.get(key);
            }
            V value;
            try {
                value = loader.load(key);
            } catch (Exception exception) {
                throw new java.util.concurrent.ExecutionException(exception);
            }
            put(key, value);
            return value;
        }

        public V getUnchecked(K key) {
            try {
                return get(key);
            } catch (java.util.concurrent.ExecutionException exception) {
                throw new RuntimeException(exception.getCause());
            }
        }

        public V getIfPresent(Object key) { return values.get(key); }

        public void put(K key, V value) {
            values.put(key, value);
            if (maximumSize >= 0 && values.size() > maximumSize) {
                values.remove(values.keySet().iterator().next());
            }
        }

        public void invalidate(Object key) { values.remove(key); }
        public void invalidateAll() { values.clear(); }
        public long size() { return values.size(); }
    }
}
