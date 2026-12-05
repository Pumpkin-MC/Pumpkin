/*
 * Guava's `BiMap`: a map whose values are unique too, with its inverse view. Compiled into
 * `library/` with the other Guava models.
 */
package com.google.common.collect;

import java.util.Map;
import java.util.Set;

public interface BiMap<K, V> extends Map<K, V> {
    V forcePut(K key, V value);

    BiMap<V, K> inverse();

    Set<V> values();
}
