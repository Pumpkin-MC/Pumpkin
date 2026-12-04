/*
 * The general frontend's `java.lang.reflect.ParameterizedType`: a generic type with its
 * arguments, which `TypeToken` and the frontend's Gson bindings build (see
 * `pumpkin.library.GsonType`). Compiled into `library/` with `Type`.
 */
package java.lang.reflect;

public interface ParameterizedType extends Type {
    Type[] getActualTypeArguments();

    Type getRawType();

    Type getOwnerType();
}
