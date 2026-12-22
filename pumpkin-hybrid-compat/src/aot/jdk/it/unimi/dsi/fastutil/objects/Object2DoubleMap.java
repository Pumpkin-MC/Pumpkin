/* fastutil's `Object2DoubleMap`, as Minecraft's entities use it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.objects;

public interface Object2DoubleMap<K> {
    double getDouble(Object key);

    double put(K key, double value);

    double removeDouble(Object key);

    double getOrDefault(Object key, double value);

    boolean containsKey(Object key);

    void defaultReturnValue(double value);

    int size();

    boolean isEmpty();

    void clear();
}
