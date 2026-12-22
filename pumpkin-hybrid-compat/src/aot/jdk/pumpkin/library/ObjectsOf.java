/* The `java.util.Objects` methods the frontend does not serve itself (`mixins::library_calls`). */
package pumpkin.library;

import java.util.function.Supplier;

public final class ObjectsOf {
    private ObjectsOf() {}

    public static Object requireNonNullElse(Object value, Object fallback) {
        if (value != null) {
            return value;
        }
        if (fallback == null) {
            throw new NullPointerException("defaultObj");
        }
        return fallback;
    }

    public static Object requireNonNullElseGet(Object value, Supplier<Object> fallback) {
        if (value != null) {
            return value;
        }
        Object made = fallback.get();
        if (made == null) {
            throw new NullPointerException("supplier.get()");
        }
        return made;
    }
}
