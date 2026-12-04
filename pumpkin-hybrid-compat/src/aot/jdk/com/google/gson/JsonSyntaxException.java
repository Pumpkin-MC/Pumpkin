/* Gson's `JsonSyntaxException`: malformed JSON, or JSON of the wrong shape for the type. */
package com.google.gson;

public final class JsonSyntaxException extends JsonParseException {
    public JsonSyntaxException(String message) {
        super(message);
    }
}
