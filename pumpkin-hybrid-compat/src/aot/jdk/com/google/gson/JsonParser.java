/* Gson's `JsonParser`: JSON text to a tree, leniently as Gson's `parseString` reads. */
package com.google.gson;

import java.io.Reader;

public final class JsonParser {
    @Deprecated
    public JsonParser() {}

    public static JsonElement parseString(String json) {
        return Gson.parseTree(json);
    }

    public static JsonElement parseReader(Reader reader) {
        return Gson.parseTree(Gson.read(reader));
    }

    @Deprecated
    public JsonElement parse(String json) {
        return parseString(json);
    }

    @Deprecated
    public JsonElement parse(Reader reader) {
        return parseReader(reader);
    }
}
