/*
 * fastutil's `Long2ObjectMap` as the general frontend models it, for a JAR compiled against
 * the server's classes (Minecraft ships fastutil). Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/it/unimi/dsi/fastutil/{longs,objects}/*.java
 * shortcut: only what Alternate Current calls; add fastutil's other methods when a mod needs
 * them.
 */
package it.unimi.dsi.fastutil.longs;

import java.util.function.BiFunction;

public interface Long2ObjectMap<V> {
    V get(long key);

    V put(long key, V value);

    V remove(long key);

    boolean containsKey(long key);

    int size();

    boolean isEmpty();

    void clear();

    V compute(long key, BiFunction<? super Long, ? super V, ? extends V> remapping);

    V computeIfAbsent(long key, Long2ObjectFunction<? extends V> mapping);

    interface Entry<V> {
        long getLongKey();

        V getValue();
    }
}
