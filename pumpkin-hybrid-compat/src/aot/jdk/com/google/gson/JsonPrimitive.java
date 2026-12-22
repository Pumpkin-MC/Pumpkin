/*
 * Gson's `JsonPrimitive`: a string, a boolean or a number. A number read from JSON keeps its
 * text, as Gson's `LazilyParsedNumber`, and converts when asked; one made from a `Number`
 * keeps it. See `JsonElement`.
 */
package com.google.gson;

public final class JsonPrimitive extends JsonElement {
    /** A `String`, a `Boolean` or a `Number`. */
    private final Object value;
    /** The text of a number read from JSON, or null. */
    private final String number;

    public JsonPrimitive(String value) {
        this.value = value;
        this.number = null;
    }

    public JsonPrimitive(Boolean value) {
        this.value = value;
        this.number = null;
    }

    public JsonPrimitive(Number value) {
        this.value = value;
        this.number = null;
    }

    public JsonPrimitive(Character value) {
        this.value = String.valueOf(value.charValue());
        this.number = null;
    }

    private JsonPrimitive(String text, boolean parsed) {
        this.value = text;
        this.number = text;
    }

    /** A number as the JSON's text holds it. */
    static JsonPrimitive parsedNumber(String text) {
        return new JsonPrimitive(text, true);
    }

    @Override
    public JsonPrimitive deepCopy() {
        return this;
    }

    public boolean isBoolean() {
        return value instanceof Boolean;
    }

    public boolean isNumber() {
        return number != null || value instanceof Number;
    }

    public boolean isString() {
        return number == null && value instanceof String;
    }

    @Override
    public boolean getAsBoolean() {
        if (value instanceof Boolean) {
            return (Boolean) value;
        }
        return Boolean.parseBoolean(getAsString());
    }

    @Override
    public Number getAsNumber() {
        if (value instanceof Number) {
            return (Number) value;
        }
        String text = number != null ? number : (String) value;
        if (text.indexOf('.') < 0 && text.indexOf('e') < 0 && text.indexOf('E') < 0) {
            long parsed = Long.parseLong(text);
            if (parsed >= Integer.MIN_VALUE && parsed <= Integer.MAX_VALUE) {
                return Integer.valueOf((int) parsed);
            }
            return Long.valueOf(parsed);
        }
        return Double.valueOf(Double.parseDouble(text));
    }

    @Override
    public String getAsString() {
        if (number != null) {
            return number;
        }
        if (value instanceof Number || value instanceof Boolean) {
            return value.toString();
        }
        return (String) value;
    }

    /** As `LazilyParsedNumber.intValue`: an `int`, else a `long`'s low bits, else a decimal's. */
    @Override
    public int getAsInt() {
        if (value instanceof Number) {
            return ((Number) value).intValue();
        }
        String text = getAsString();
        if (text.indexOf('.') < 0 && text.indexOf('e') < 0 && text.indexOf('E') < 0) {
            return (int) Long.parseLong(text);
        }
        return (int) Double.parseDouble(text);
    }

    @Override
    public long getAsLong() {
        if (value instanceof Number) {
            return ((Number) value).longValue();
        }
        String text = getAsString();
        if (text.indexOf('.') < 0 && text.indexOf('e') < 0 && text.indexOf('E') < 0) {
            return Long.parseLong(text);
        }
        return (long) Double.parseDouble(text);
    }

    @Override
    public double getAsDouble() {
        if (value instanceof Number) {
            return ((Number) value).doubleValue();
        }
        return Double.parseDouble(getAsString());
    }

    public java.math.BigDecimal getAsBigDecimal() {
        return new java.math.BigDecimal(getAsString());
    }

    /** The text Gson writes: a number's own, a string quoted by the writer. */
    String numberText() {
        if (number != null) {
            return number;
        }
        return value.toString();
    }

    @Override
    public boolean equals(Object other) {
        if (!(other instanceof JsonPrimitive)) {
            return false;
        }
        JsonPrimitive that = (JsonPrimitive) other;
        if (isNumber() && that.isNumber()) {
            return getAsDouble() == that.getAsDouble();
        }
        return isNumber() == that.isNumber() && getAsString().equals(that.getAsString())
                && isBoolean() == that.isBoolean();
    }

    @Override
    public int hashCode() {
        if (isNumber()) {
            long bits = Double.doubleToLongBits(getAsDouble());
            return (int) (bits ^ (bits >>> 32));
        }
        return getAsString().hashCode();
    }
}
