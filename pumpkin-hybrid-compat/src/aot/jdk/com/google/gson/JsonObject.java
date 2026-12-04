/* Gson's `JsonObject`: members in insertion order, as Gson's `LinkedTreeMap`. See `JsonElement`. */
package com.google.gson;

import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Set;

public final class JsonObject extends JsonElement {
    private final LinkedHashMap<String, JsonElement> members = new LinkedHashMap<>();

    public JsonObject() {}

    @Override
    public JsonObject deepCopy() {
        JsonObject copy = new JsonObject();
        for (Map.Entry<String, JsonElement> entry : members.entrySet()) {
            copy.add(entry.getKey(), entry.getValue().deepCopy());
        }
        return copy;
    }

    public void add(String property, JsonElement value) {
        members.put(property, value == null ? JsonNull.INSTANCE : value);
    }

    public JsonElement remove(String property) {
        return members.remove(property);
    }

    public void addProperty(String property, String value) {
        add(property, value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void addProperty(String property, Number value) {
        add(property, value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void addProperty(String property, Boolean value) {
        add(property, value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void addProperty(String property, Character value) {
        add(property, value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public Set<Map.Entry<String, JsonElement>> entrySet() {
        return members.entrySet();
    }

    public Set<String> keySet() {
        return members.keySet();
    }

    public int size() {
        return members.size();
    }

    public boolean isEmpty() {
        return members.isEmpty();
    }

    public boolean has(String property) {
        return members.containsKey(property);
    }

    public JsonElement get(String property) {
        return members.get(property);
    }

    public JsonPrimitive getAsJsonPrimitive(String property) {
        return (JsonPrimitive) members.get(property);
    }

    public JsonArray getAsJsonArray(String property) {
        return (JsonArray) members.get(property);
    }

    public JsonObject getAsJsonObject(String property) {
        return (JsonObject) members.get(property);
    }

    /** The members themselves, as Gson's live view. */
    public Map<String, JsonElement> asMap() {
        return members;
    }

    @Override
    public boolean equals(Object other) {
        return other == this || other instanceof JsonObject && ((JsonObject) other).members.equals(members);
    }

    @Override
    public int hashCode() {
        return members.hashCode();
    }
}
