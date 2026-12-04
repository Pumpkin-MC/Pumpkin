/*
 * A generic type the frontend's Gson model knows: its raw class and arguments, equal to another
 * of the same raw class and arguments, as the JDK's. `TypeToken` builds them, and the bindings
 * the frontend writes build each field's from its `Signature` (`mixins::gson_bindings`).
 */
package pumpkin.library;

import java.lang.reflect.ParameterizedType;
import java.lang.reflect.Type;

public final class GsonType implements ParameterizedType {
    private final Type raw;
    private final Type[] arguments;

    private GsonType(Type raw, Type[] arguments) {
        this.raw = raw;
        this.arguments = arguments;
    }

    public static Type of(Type raw, Type[] arguments) {
        return new GsonType(raw, arguments);
    }

    @Override
    public Type[] getActualTypeArguments() {
        return arguments;
    }

    @Override
    public Type getRawType() {
        return raw;
    }

    @Override
    public Type getOwnerType() {
        return null;
    }

    /** The raw class of a type: itself, or a generic type's. */
    public static Type raw(Type type) {
        return type instanceof ParameterizedType ? ((ParameterizedType) type).getRawType() : type;
    }

    /** The `index`th argument of a generic type, or `Object` for a raw one. */
    public static Type argument(Type type, int index) {
        if (type instanceof ParameterizedType) {
            Type[] arguments = ((ParameterizedType) type).getActualTypeArguments();
            if (index < arguments.length) {
                return arguments[index];
            }
        }
        return Object.class;
    }

    @Override
    public boolean equals(Object other) {
        if (!(other instanceof GsonType)) {
            return false;
        }
        GsonType that = (GsonType) other;
        if (!raw.equals(that.raw) || arguments.length != that.arguments.length) {
            return false;
        }
        for (int i = 0; i < arguments.length; i++) {
            if (!arguments[i].equals(that.arguments[i])) {
                return false;
            }
        }
        return true;
    }

    @Override
    public int hashCode() {
        int hash = raw.hashCode();
        for (Type argument : arguments) {
            hash = hash * 31 + argument.hashCode();
        }
        return hash;
    }
}
