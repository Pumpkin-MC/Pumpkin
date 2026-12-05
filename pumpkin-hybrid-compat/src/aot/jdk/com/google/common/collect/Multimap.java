/*
 * Guava's `Multimap`: several values per key. Compiled into `library/` with the other Guava
 * models.
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.Map;
import java.util.Set;

public interface Multimap<K, V> {
    int size();
    boolean isEmpty();
    boolean containsKey(Object key);
    boolean containsValue(Object value);
    boolean put(K key, V value);
    boolean remove(Object key, Object value);
    Collection<V> removeAll(Object key);
    void clear();
    Collection<V> get(K key);
    Set<K> keySet();
    Collection<V> values();
    Map<K, Collection<V>> asMap();
}
