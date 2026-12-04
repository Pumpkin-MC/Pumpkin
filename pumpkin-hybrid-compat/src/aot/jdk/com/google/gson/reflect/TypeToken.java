/*
 * Gson's `TypeToken` as the general frontend models it: a type, which `get` and
 * `getParameterized` give, and which an anonymous subclass (`new TypeToken<List<Foo>>() {}`)
 * takes from the `pumpkin$type` the frontend writes into it from its `Signature`
 * (`mixins::gson_bindings`). See `com.google.gson.Gson`.
 */
package com.google.gson.reflect;

import java.lang.reflect.Type;

public class TypeToken<T> {
    private final Type type;

    protected TypeToken() {
        this.type = pumpkin$type();
    }

    private TypeToken(Type type) {
        this.type = type;
    }

    /** The type argument of an anonymous subclass; `Object` for this class itself. */
    protected Type pumpkin$type() {
        return Object.class;
    }

    public static TypeToken<?> get(Type type) {
        return new TypeToken<Object>(type);
    }

    public static <T> TypeToken<T> get(Class<T> type) {
        return new TypeToken<T>(type);
    }

    public static TypeToken<?> getParameterized(Type rawType, Type... typeArguments) {
        return new TypeToken<Object>(pumpkin.library.GsonType.of(rawType, typeArguments));
    }

    public final Type getType() {
        return type;
    }

    public final Class<? super T> getRawType() {
        @SuppressWarnings("unchecked")
        Class<? super T> raw = (Class<? super T>) pumpkin.library.GsonType.raw(type);
        return raw;
    }

    @Override
    public final boolean equals(Object other) {
        return other instanceof TypeToken && ((TypeToken<?>) other).type.equals(type);
    }

    @Override
    public final int hashCode() {
        return type.hashCode();
    }
}
