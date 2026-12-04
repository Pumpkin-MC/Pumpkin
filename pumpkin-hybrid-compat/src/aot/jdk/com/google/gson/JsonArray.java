/*
 * Gson's `JsonArray`. An array of one element answers `getAsString` and the like with that
 * element's, as Gson's does. See `JsonElement`.
 */
package com.google.gson;

import java.util.ArrayList;
import java.util.Iterator;
import java.util.List;

public final class JsonArray extends JsonElement implements Iterable<JsonElement> {
    private final ArrayList<JsonElement> elements = new ArrayList<>();

    public JsonArray() {}

    public JsonArray(int capacity) {}

    @Override
    public JsonArray deepCopy() {
        JsonArray copy = new JsonArray();
        for (JsonElement element : elements) {
            copy.add(element.deepCopy());
        }
        return copy;
    }

    public void add(Boolean value) {
        elements.add(value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void add(Character value) {
        elements.add(value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void add(Number value) {
        elements.add(value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void add(String value) {
        elements.add(value == null ? JsonNull.INSTANCE : new JsonPrimitive(value));
    }

    public void add(JsonElement value) {
        elements.add(value == null ? JsonNull.INSTANCE : value);
    }

    public void addAll(JsonArray array) {
        elements.addAll(array.elements);
    }

    public JsonElement set(int index, JsonElement element) {
        return elements.set(index, element == null ? JsonNull.INSTANCE : element);
    }

    public boolean remove(JsonElement element) {
        return elements.remove(element);
    }

    public JsonElement remove(int index) {
        return elements.remove(index);
    }

    public boolean contains(JsonElement element) {
        return elements.contains(element);
    }

    public int size() {
        return elements.size();
    }

    public boolean isEmpty() {
        return elements.isEmpty();
    }

    @Override
    public Iterator<JsonElement> iterator() {
        return elements.iterator();
    }

    public JsonElement get(int index) {
        return elements.get(index);
    }

    /** The elements themselves, as Gson's live view. */
    public List<JsonElement> asList() {
        return elements;
    }

    private JsonElement single() {
        if (elements.size() == 1) {
            return elements.get(0);
        }
        throw new IllegalStateException("Array must have size 1, but has size " + elements.size());
    }

    @Override
    public Number getAsNumber() {
        return single().getAsNumber();
    }

    @Override
    public String getAsString() {
        return single().getAsString();
    }

    @Override
    public double getAsDouble() {
        return single().getAsDouble();
    }

    @Override
    public long getAsLong() {
        return single().getAsLong();
    }

    @Override
    public int getAsInt() {
        return single().getAsInt();
    }

    @Override
    public boolean getAsBoolean() {
        return single().getAsBoolean();
    }

    @Override
    public boolean equals(Object other) {
        return other == this || other instanceof JsonArray && ((JsonArray) other).elements.equals(elements);
    }

    @Override
    public int hashCode() {
        return elements.hashCode();
    }
}
