/* fastutil's `Int2ObjectFunction`, as a lambda makes it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.ints;

@FunctionalInterface
public interface Int2ObjectFunction<V> {
    V get(int key);
}
