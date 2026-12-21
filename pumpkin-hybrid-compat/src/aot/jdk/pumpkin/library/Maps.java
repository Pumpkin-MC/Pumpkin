/*
 * `Map.putAll` and `Map.forEach` for the frontend's maps, as the JDK's: every entry of the other
 * map in its order put into this one, or given to the action. Calls to them become these.
 */
package pumpkin.library;

import java.util.Map;
import java.util.Objects;

public final class Maps {
    private Maps() {}

    /**
     * `Map.forEach`: each entry in the map's order.
     * shortcut: a change by the action shows at the next entry, where `HashMap.forEach` throws
     * once it has gone through them all; model that when a mod changes a map from its action.
     */
    @SuppressWarnings("unchecked")
    public static void forEach(Map<?, ?> map, java.util.function.BiConsumer<Object, Object> action) {
        Objects.requireNonNull(action);
        for (Map.Entry<?, ?> entry : map.entrySet()) {
            action.accept(entry.getKey(), entry.getValue());
        }
    }

    // `Map`'s default methods, as the interface writes them, for a mod's class that implements
    // `Map` without overriding them.

    public static Object getOrDefault(Map<Object, Object> map, Object key, Object defaultValue) {
        Object v;
        return ((v = map.get(key)) != null || map.containsKey(key)) ? v : defaultValue;
    }

    public static Object putIfAbsent(Map<Object, Object> map, Object key, Object value) {
        Object v = map.get(key);
        if (v == null) {
            v = map.put(key, value);
        }
        return v;
    }

    public static Object computeIfAbsent(Map<Object, Object> map, Object key, java.util.function.Function<Object, Object> mappingFunction) {
        Objects.requireNonNull(mappingFunction);
        Object v;
        if ((v = map.get(key)) == null) {
            Object newValue;
            if ((newValue = mappingFunction.apply(key)) != null) {
                map.put(key, newValue);
                return newValue;
            }
        }
        return v;
    }

    public static Object computeIfPresent(Map<Object, Object> map, Object key, java.util.function.BiFunction<Object, Object, Object> remappingFunction) {
        Objects.requireNonNull(remappingFunction);
        Object oldValue;
        if ((oldValue = map.get(key)) != null) {
            Object newValue = remappingFunction.apply(key, oldValue);
            if (newValue != null) {
                map.put(key, newValue);
                return newValue;
            } else {
                map.remove(key);
                return null;
            }
        }
        return null;
    }

    public static Object compute(Map<Object, Object> map, Object key, java.util.function.BiFunction<Object, Object, Object> remappingFunction) {
        Objects.requireNonNull(remappingFunction);
        Object oldValue = map.get(key);
        Object newValue = remappingFunction.apply(key, oldValue);
        if (newValue == null) {
            if (oldValue != null || map.containsKey(key)) {
                map.remove(key);
            }
            return null;
        }
        map.put(key, newValue);
        return newValue;
    }

    public static Object merge(Map<Object, Object> map, Object key, Object value, java.util.function.BiFunction<Object, Object, Object> remappingFunction) {
        Objects.requireNonNull(remappingFunction);
        Objects.requireNonNull(value);
        Object oldValue = map.get(key);
        Object newValue = (oldValue == null) ? value : remappingFunction.apply(oldValue, value);
        if (newValue == null) {
            map.remove(key);
        } else {
            map.put(key, newValue);
        }
        return newValue;
    }

    public static void putAll(Map<Object, Object> map, Map<?, ?> other) {
        Objects.requireNonNull(map);
        for (Map.Entry<?, ?> entry : other.entrySet()) {
            map.put(entry.getKey(), entry.getValue());
        }
    }

    /** `ConcurrentHashMap.forEachValue(threshold, action)`: each value in the map. */
    public static void forEachValue(Map<?, ?> map, long parallelismThreshold, java.util.function.Consumer<Object> action) {
        Objects.requireNonNull(action);
        for (Object value : map.values()) {
            action.accept(value);
        }
    }

    /** `Map.remove(key, value)`: remove only if mapped to `value`. */
    public static boolean removeEntry(Map<Object, Object> map, Object key, Object value) {
        Objects.requireNonNull(map);
        Object cur = map.get(key);
        if (!Objects.equals(cur, value) || (cur == null && !map.containsKey(key))) {
            return false;
        }
        map.remove(key);
        return true;
    }

    /** `Map.replace(key, value)`: replace entry only if currently mapped. */
    public static Object replace(Map<Object, Object> map, Object key, Object value) {
        Objects.requireNonNull(map);
        Object cur;
        if (((cur = map.get(key)) != null) || map.containsKey(key)) {
            cur = map.put(key, value);
        }
        return cur;
    }
}
