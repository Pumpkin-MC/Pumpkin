/* fastutil's `Object2BooleanFunction`, as a lambda makes it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.objects;

@FunctionalInterface
public interface Object2BooleanFunction<K> {
    boolean getBoolean(Object key);
}
