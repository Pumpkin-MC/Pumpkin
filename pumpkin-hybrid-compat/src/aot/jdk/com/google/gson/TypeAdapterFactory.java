/* Gson's `TypeAdapterFactory`, asked for the adapter of each type before the built-in ones. */
package com.google.gson;

import com.google.gson.reflect.TypeToken;

public interface TypeAdapterFactory {
    <T> TypeAdapter<T> create(Gson gson, TypeToken<T> type);
}
