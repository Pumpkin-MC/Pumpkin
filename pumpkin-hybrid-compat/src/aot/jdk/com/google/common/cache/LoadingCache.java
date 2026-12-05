/*
 * Guava's `LoadingCache`: values its loader computes once per key. Compiled into `library/`
 * with the other Guava models.
 */
package com.google.common.cache;

public interface LoadingCache<K, V> {
    V get(K key) throws java.util.concurrent.ExecutionException;

    V getUnchecked(K key);

    V getIfPresent(Object key);

    void put(K key, V value);

    void invalidate(Object key);

    void invalidateAll();

    long size();
}
