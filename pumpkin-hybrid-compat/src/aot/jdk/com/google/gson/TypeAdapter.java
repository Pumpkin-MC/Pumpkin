/*
 * Gson's `TypeAdapter`. shortcut: the model reads and writes trees, not streams, so an adapter
 * of the mod is used through `fromJsonTree` and `toJsonTree` only when it overrides them;
 * model `JsonReader` over a tree when a mod's adapter reads a stream.
 */
package com.google.gson;

public abstract class TypeAdapter<T> {
    public TypeAdapter() {}

    public T fromJsonTree(JsonElement json) {
        throw new UnsupportedOperationException("TypeAdapter.read");
    }

    public JsonElement toJsonTree(T value) {
        throw new UnsupportedOperationException("TypeAdapter.write");
    }

    public final TypeAdapter<T> nullSafe() {
        return this;
    }
}
