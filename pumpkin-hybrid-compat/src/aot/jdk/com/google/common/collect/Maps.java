/* Guava's `Maps` factories, as plain maps (`GuavaMaps.class`); `newEnumMap` is a tree, as `mixins::enum_maps` makes an `EnumMap`. Compiled into `library/`. */
package com.google.common.collect;

import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ConcurrentMap;

public final class Maps {
    private Maps() {}

    public static <K, V> HashMap<K, V> newHashMap() {
        return new HashMap<>();
    }

    public static <K, V> HashMap<K, V> newHashMap(Map<? extends K, ? extends V> map) {
        return new HashMap<>(map);
    }

    public static <K, V> HashMap<K, V> newHashMapWithExpectedSize(int size) {
        return new HashMap<>();
    }

    public static <K, V> LinkedHashMap<K, V> newLinkedHashMap() {
        return new LinkedHashMap<>();
    }

    public static <K, V> ConcurrentMap<K, V> newConcurrentMap() {
        return new ConcurrentHashMap<>();
    }

    public static <K, V> TreeMap<K, V> newTreeMap() {
        return new TreeMap<>();
    }

    /** `newEnumMap(type)`, whose calls `mixins::library_calls` sends here. */
    public static <K, V> TreeMap<K, V> enumMap(Class<K> type) {
        return new TreeMap<>();
    }
}
