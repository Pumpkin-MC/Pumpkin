/*
 * Guava's `CacheLoader`: how a cache computes a missing value. Compiled into `library/` with
 * the other Guava models.
 */
package com.google.common.cache;

public abstract class CacheLoader<K, V> {
    protected CacheLoader() {}

    public abstract V load(K key) throws Exception;
}
