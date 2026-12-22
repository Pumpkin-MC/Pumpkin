/* See `Object2DoubleMap`. The order is never read. Compiled into `library/`. */
package it.unimi.dsi.fastutil.objects;

import java.util.HashMap;

public final class Object2DoubleArrayMap<K> implements Object2DoubleMap<K> {
    private final HashMap<Object, Double> values = new HashMap<>();
    private double missing;

    public Object2DoubleArrayMap() {}

    public Object2DoubleArrayMap(int capacity) {}

    @Override
    public double getDouble(Object key) {
        return getOrDefault(key, missing);
    }

    @Override
    public double getOrDefault(Object key, double value) {
        Double found = values.get(key);
        return found == null ? value : found.doubleValue();
    }

    @Override
    public double put(K key, double value) {
        double previous = getDouble(key);
        values.put(key, Double.valueOf(value));
        return previous;
    }

    @Override
    public double removeDouble(Object key) {
        Double found = values.remove(key);
        return found == null ? missing : found.doubleValue();
    }

    @Override
    public boolean containsKey(Object key) {
        return values.containsKey(key);
    }

    @Override
    public void defaultReturnValue(double value) {
        missing = value;
    }

    @Override
    public int size() {
        return values.size();
    }

    @Override
    public boolean isEmpty() {
        return values.isEmpty();
    }

    @Override
    public void clear() {
        values.clear();
    }
}
