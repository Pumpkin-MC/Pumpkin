/* fastutil's `Object2BooleanMap`, as Minecraft's entities use it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.objects;

public interface Object2BooleanMap<K> {
    boolean getBoolean(Object key);

    boolean put(K key, boolean value);

    boolean removeBoolean(Object key);

    boolean getOrDefault(Object key, boolean value);

    boolean containsKey(Object key);

    void defaultReturnValue(boolean value);

    int size();

    boolean isEmpty();

    void clear();

    boolean computeIfAbsent(K key, java.util.function.Predicate<? super K> mapping);

    boolean computeIfAbsent(K key, Object2BooleanFunction<? super K> mapping);
}
