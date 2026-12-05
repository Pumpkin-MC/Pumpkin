/*
 * Guava's `HashBasedTable`: a map of rows, each a map of columns, both in insertion order. A
 * row with no values left goes, as Guava's. Compiled into `library/` with the other Guava models.
 */
package com.google.common.collect;

import java.util.ArrayList;
import java.util.Collection;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

public final class HashBasedTable<R, C, V> implements Table<R, C, V> {
    private final LinkedHashMap<R, Map<C, V>> rows = new LinkedHashMap<>();

    private HashBasedTable() {}

    public static <R, C, V> HashBasedTable<R, C, V> create() {
        return new HashBasedTable<>();
    }

    public boolean contains(Object rowKey, Object columnKey) {
        Map<C, V> row = rows.get(rowKey);
        return row != null && row.containsKey(columnKey);
    }

    public boolean containsRow(Object rowKey) { return rows.containsKey(rowKey); }

    public V get(Object rowKey, Object columnKey) {
        Map<C, V> row = rows.get(rowKey);
        return row == null ? null : row.get(columnKey);
    }

    public V put(R rowKey, C columnKey, V value) {
        if (rowKey == null || columnKey == null || value == null) {
            throw new NullPointerException();
        }
        Map<C, V> row = rows.get(rowKey);
        if (row == null) {
            row = new LinkedHashMap<>();
            rows.put(rowKey, row);
        }
        return row.put(columnKey, value);
    }

    public V remove(Object rowKey, Object columnKey) {
        Map<C, V> row = rows.get(rowKey);
        if (row == null) {
            return null;
        }
        V old = row.remove(columnKey);
        if (row.isEmpty()) {
            rows.remove(rowKey);
        }
        return old;
    }

    public void clear() { rows.clear(); }

    public int size() {
        int size = 0;
        for (Map<C, V> row : rows.values()) {
            size += row.size();
        }
        return size;
    }

    public boolean isEmpty() { return rows.isEmpty(); }

    // shortcut: an absent row is a new empty map that writes do not reach; Guava's view adds
    // the row. Upgrade when a mod puts through `row(key)`.
    public Map<C, V> row(R rowKey) {
        Map<C, V> row = rows.get(rowKey);
        return row == null ? new LinkedHashMap<>() : row;
    }

    public Set<R> rowKeySet() { return rows.keySet(); }

    public Collection<V> values() {
        ArrayList<V> all = new ArrayList<>();
        for (Map<C, V> row : rows.values()) {
            all.addAll(row.values());
        }
        return all;
    }

    public String toString() { return rows.toString(); }
}
