/*
 * What Gson does by reflection on the JAR's classes, which the frontend writes at compile time
 * (`mixins::gson_bindings`) in place of these bodies: make and fill an object of a bound class
 * from a JSON object, write one into a JSON object, and an enum's constant from its JSON name
 * and back. Without bound classes, nothing is bound.
 */
package pumpkin.library;

import com.google.gson.Gson;
import com.google.gson.JsonObject;

public final class GsonBindings {
    private GsonBindings() {}

    /** A new object of `type` filled from `json`, or null when `type` is not bound. */
    public static Object read(Class<?> type, Gson gson, JsonObject json) {
        return null;
    }

    /** `value`'s fields written into `json`; false when its class is not bound. */
    public static boolean write(Object value, Gson gson, JsonObject json) {
        return false;
    }

    /** The constant of the bound enum `type` named `name` in JSON, or null. */
    public static Object constant(Class<?> type, String name) {
        return null;
    }

    /** The JSON name of a bound enum's constant, or null when its class is not bound. */
    public static String constantName(Object constant) {
        return null;
    }

    /** Whether `type` is a known enum (mod or server). */
    public static boolean isEnum(Class<?> type) {
        return false;
    }

    /** The constant of `type` named `name` ignoring case, or null. */
    public static Object constantIgnoreCase(Class<?> type, String name) {
        return null;
    }
}
