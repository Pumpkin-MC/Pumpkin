/*
 * fastutil's `Int2ObjectMap` as DataFixerUpper's `KeyCompressor` uses it. Compiled with the
 * other fastutil models.
 */
package it.unimi.dsi.fastutil.ints;

public interface Int2ObjectMap<V> {
    V get(int key);

    V put(int key, V value);

    boolean containsKey(int key);

    int size();

    V remove(int key);

    V computeIfAbsent(int key, Int2ObjectFunction<? extends V> mapping);

    boolean isEmpty();

    void clear();

    java.util.Collection<V> values();
}
