/* See `Object2BooleanMap`. The order is never read. Compiled into `library/`. */
package it.unimi.dsi.fastutil.objects;

import java.util.HashMap;

public final class Object2BooleanOpenHashMap<K> implements Object2BooleanMap<K> {
    private final HashMap<Object, Boolean> values = new HashMap<>();
    private boolean missing;

    public Object2BooleanOpenHashMap() {}

    public Object2BooleanOpenHashMap(int capacity) {}

    @Override
    public boolean getBoolean(Object key) {
        return getOrDefault(key, missing);
    }

    @Override
    public boolean getOrDefault(Object key, boolean value) {
        Boolean found = values.get(key);
        return found == null ? value : found.booleanValue();
    }

    @Override
    public boolean put(K key, boolean value) {
        boolean previous = getBoolean(key);
        values.put(key, Boolean.valueOf(value));
        return previous;
    }

    @Override
    public boolean removeBoolean(Object key) {
        Boolean found = values.remove(key);
        return found == null ? missing : found.booleanValue();
    }

    @Override
    public boolean containsKey(Object key) {
        return values.containsKey(key);
    }

    @Override
    public void defaultReturnValue(boolean value) {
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

    @Override
    public boolean computeIfAbsent(K key, java.util.function.Predicate<? super K> mapping) {
        Boolean found = values.get(key);
        if (found != null) {
            return found.booleanValue();
        }
        boolean value = mapping.test(key);
        values.put(key, Boolean.valueOf(value));
        return value;
    }

    @Override
    public boolean computeIfAbsent(K key, Object2BooleanFunction<? super K> mapping) {
        Boolean found = values.get(key);
        if (found != null) {
            return found.booleanValue();
        }
        boolean value = mapping.getBoolean(key);
        values.put(key, Boolean.valueOf(value));
        return value;
    }
}
