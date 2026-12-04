/* Gson's `FieldAttributes` of a bound field: its name and declaring class. */
package com.google.gson;

public final class FieldAttributes {
    private final Class<?> declaringClass;
    private final String name;

    public FieldAttributes(Class<?> declaringClass, String name) {
        this.declaringClass = declaringClass;
        this.name = name;
    }

    public Class<?> getDeclaringClass() {
        return declaringClass;
    }

    public String getName() {
        return name;
    }
}
