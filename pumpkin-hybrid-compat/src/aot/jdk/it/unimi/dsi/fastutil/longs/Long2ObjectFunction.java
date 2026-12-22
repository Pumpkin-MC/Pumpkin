/* fastutil's `Long2ObjectFunction`, as a lambda makes it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.longs;

@FunctionalInterface
public interface Long2ObjectFunction<V> {
    V get(long key);
}
