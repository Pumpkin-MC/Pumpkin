/*
 * fastutil's `Object2IntMap` as DataFixerUpper's `KeyCompressor` uses it. Compiled with the
 * other fastutil models.
 */
package it.unimi.dsi.fastutil.objects;

public interface Object2IntMap<K> {
    int getInt(Object key);

    int put(K key, int value);

    boolean containsKey(Object key);

    int size();

    void defaultReturnValue(int value);

    int getOrDefault(Object key, int value);

    int removeInt(Object key);

    boolean isEmpty();

    void clear();
}
