/* Gson's `ExclusionStrategy`, asked for each field a bound class reads or writes. */
package com.google.gson;

public interface ExclusionStrategy {
    boolean shouldSkipField(FieldAttributes f);

    boolean shouldSkipClass(Class<?> clazz);
}
