/* Gson's `JsonDeserializationContext`: the `Gson` that called the deserializer. */
package com.google.gson;

import java.lang.reflect.Type;

public interface JsonDeserializationContext {
    <T> T deserialize(JsonElement json, Type typeOfT) throws JsonParseException;
}
