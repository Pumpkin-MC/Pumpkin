/*
 * Guava's `Table`: values by a row key and a column key. Compiled into `library/` with the
 * other Guava models.
 */
package com.google.common.collect;

import java.util.Collection;
import java.util.Map;
import java.util.Set;

public interface Table<R, C, V> {
    boolean contains(Object rowKey, Object columnKey);
    boolean containsRow(Object rowKey);
    V get(Object rowKey, Object columnKey);
    V put(R rowKey, C columnKey, V value);
    V remove(Object rowKey, Object columnKey);
    void clear();
    int size();
    boolean isEmpty();
    Map<C, V> row(R rowKey);
    Set<R> rowKeySet();
    Collection<V> values();
}
