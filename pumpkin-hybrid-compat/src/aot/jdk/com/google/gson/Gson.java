/*
 * Gson's `Gson` as the general frontend models it, for a mod compiled against the server's
 * classes (Minecraft ships Gson). JSON text is read into the tree (`JsonElement`) and bound
 * from it; objects are written into the tree and then as text, as Gson's `JsonWriter` writes
 * it (HTML-safe escapes unless `disableHtmlEscaping`, `setPrettyPrinting`'s two spaces, null
 * members left out).
 *
 * Binding follows Gson's order: the adapters `registerTypeAdapter` registered (the last one
 * first) for the exact type, then its factories, then the built-in types: the tree itself,
 * strings, numbers, booleans and characters, lists, sets and maps with their element types,
 * enums by constant name, and the JAR's classes. Gson reaches a class's fields by reflection;
 * the frontend writes that at compile time instead (`pumpkin.library.GsonBindings`,
 * `mixins::gson_bindings`): each bound field's name, `@SerializedName`, `@Expose` and generic
 * type. An untyped number is a `Double`, as Gson's `ObjectTypeAdapter`.
 *
 * shortcut: no arrays, no `registerTypeHierarchyAdapter` and no stream `TypeAdapter`s (see
 * `TypeAdapter`); other types throw `UnsupportedOperationException`. Compiled into `library/`
 * by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out>
 *     src/aot/jdk/com/google/gson/{,reflect/}*.java src/aot/jdk/java/lang/reflect/*.java
 *     src/aot/jdk/pumpkin/library/Gson{Type,Bindings}.java
 */
package com.google.gson;

import com.google.gson.reflect.TypeToken;
import java.io.Reader;
import java.lang.reflect.Type;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collection;
import java.util.EnumMap;
import java.util.EnumSet;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;
import pumpkin.library.GsonBindings;
import pumpkin.library.GsonType;

public final class Gson {
    /** What `readField` gives for a field the JSON leaves as it is. */
    public static final Object UNSET = new Object();

    final boolean pretty;
    final boolean escapeHtml;
    final boolean exposedOnly;
    final FieldNamingPolicy naming;
    /** `{Type, adapter}`, in registration order. */
    final ArrayList<Object[]> adapters;
    final ArrayList<TypeAdapterFactory> factories;
    final ArrayList<ExclusionStrategy> deserializationExclusions;
    final ArrayList<ExclusionStrategy> serializationExclusions;
    private final Context context = new Context();

    public Gson() {
        this(new GsonBuilder());
    }

    Gson(GsonBuilder builder) {
        this.pretty = builder.pretty;
        this.escapeHtml = builder.escapeHtml;
        this.exposedOnly = builder.exposedOnly;
        this.naming = builder.naming;
        this.adapters = new ArrayList<>(builder.adapters);
        this.factories = new ArrayList<>(builder.factories);
        this.deserializationExclusions = new ArrayList<>(builder.deserializationExclusions);
        this.serializationExclusions = new ArrayList<>(builder.serializationExclusions);
    }

    public GsonBuilder newBuilder() {
        return new GsonBuilder(this);
    }

    /** Whether the bound objects read and write only their `@Expose` fields. */
    public boolean exposedOnly() {
        return exposedOnly;
    }

    private final class Context implements JsonDeserializationContext, JsonSerializationContext {
        @Override
        @SuppressWarnings("unchecked")
        public <T> T deserialize(JsonElement json, Type typeOfT) {
            return (T) Gson.this.deserialize(json, typeOfT);
        }

        @Override
        public JsonElement serialize(Object src) {
            return Gson.this.serialize(src, (src == null || src instanceof Object[]) ? null : src.getClass());
        }

        @Override
        public JsonElement serialize(Object src, Type typeOfSrc) {
            return Gson.this.serialize(src, typeOfSrc);
        }
    }

    // Reading.

    @SuppressWarnings("unchecked")
    public <T> T fromJson(String json, Class<T> classOfT) {
        return (T) fromJson(json, (Type) classOfT);
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(String json, Type typeOfT) {
        if (json == null) {
            return null;
        }
        return (T) fromJson(parseTree(json), typeOfT);
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(String json, TypeToken<T> typeOfT) {
        return (T) fromJson(json, typeOfT.getType());
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(Reader json, Class<T> classOfT) {
        return (T) fromJson(json, (Type) classOfT);
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(Reader json, Type typeOfT) {
        return (T) fromJson(parseTree(read(json)), typeOfT);
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(Reader json, TypeToken<T> typeOfT) {
        return (T) fromJson(json, typeOfT.getType());
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(JsonElement json, Class<T> classOfT) {
        return (T) fromJson(json, (Type) classOfT);
    }

    /** An empty document, or none, is null. */
    @SuppressWarnings("unchecked")
    public <T> T fromJson(JsonElement json, Type typeOfT) {
        if (json == null || json.isJsonNull()) {
            return null;
        }
        return (T) deserialize(json, typeOfT);
    }

    @SuppressWarnings("unchecked")
    public <T> T fromJson(JsonElement json, TypeToken<T> typeOfT) {
        return (T) fromJson(json, typeOfT.getType());
    }

    /** The registered adapter for `type`, or its raw class when parameterized, the last one registered first. */
    private Object adapter(Type type) {
        for (int i = adapters.size() - 1; i >= 0; i--) {
            Object[] entry = adapters.get(i);
            if (entry[0].equals(type)) {
                return entry[1];
            }
        }
        Type raw = GsonType.raw(type);
        if (raw != type) {
            for (int i = adapters.size() - 1; i >= 0; i--) {
                Object[] entry = adapters.get(i);
                if (entry[0].equals(raw)) {
                    return entry[1];
                }
            }
        }
        return null;
    }

    /** A factory's adapter for `type`, as Gson asks its factories in order. */
    private TypeAdapter<?> factoryAdapter(Type type) {
        for (TypeAdapterFactory factory : factories) {
            TypeAdapter<?> made = factory.create(this, TypeToken.get(type));
            if (made != null) {
                return made;
            }
        }
        return null;
    }

    /** `json` bound as `type`. */
    public Object deserialize(JsonElement json, Type type) {
        if (json == null) {
            return null;
        }
        Object adapter = adapter(type);
        if (adapter instanceof JsonDeserializer) {
            if (json.isJsonNull()) {
                return null;
            }
            return ((JsonDeserializer<?>) adapter).deserialize(json, type, context);
        }
        if (adapter instanceof TypeAdapter) {
            return ((TypeAdapter<?>) adapter).fromJsonTree(json);
        }
        if (!factories.isEmpty()) {
            TypeAdapter<?> made = factoryAdapter(type);
            if (made != null) {
                return made.fromJsonTree(json);
            }
        }
        Type raw = GsonType.raw(type);
        if (raw == JsonElement.class || raw == JsonObject.class || raw == JsonArray.class
                || raw == JsonPrimitive.class || raw == JsonNull.class) {
            return json;
        }
        if (json.isJsonNull()) {
            return null;
        }
        if (raw == String.class) {
            if (!json.isJsonPrimitive()) {
                throw new JsonSyntaxException("Expected a string but was " + json);
            }
            return json.getAsString();
        }
        if (raw == Integer.class || raw == Integer.TYPE) {
            return Integer.valueOf(json.getAsInt());
        }
        if (raw == Long.class || raw == Long.TYPE) {
            return Long.valueOf(json.getAsLong());
        }
        if (raw == Double.class || raw == Double.TYPE) {
            return Double.valueOf(json.getAsDouble());
        }
        if (raw == Float.class || raw == Float.TYPE) {
            return Float.valueOf(json.getAsFloat());
        }
        if (raw == Boolean.class || raw == Boolean.TYPE) {
            return Boolean.valueOf(json.getAsBoolean());
        }
        if (raw == Short.class || raw == Short.TYPE) {
            return Short.valueOf(json.getAsShort());
        }
        if (raw == Byte.class || raw == Byte.TYPE) {
            return Byte.valueOf(json.getAsByte());
        }
        if (raw == Character.class || raw == Character.TYPE) {
            return Character.valueOf(json.getAsString().charAt(0));
        }
        if (raw == Number.class) {
            return json.getAsNumber();
        }
        if (raw == UUID.class) {
            return UUID.fromString(json.getAsString());
        }
        if (raw == Object.class) {
            return natural(json);
        }
        if (raw == ArrayDeque.class) {
            ArrayDeque<Object> deque = new ArrayDeque<>();
            Type element = GsonType.argument(type, 0);
            for (JsonElement item : json.getAsJsonArray()) {
                deque.add(deserialize(item, element));
            }
            return deque;
        }
        if (raw == List.class || raw == ArrayList.class || raw == Collection.class || raw == Iterable.class) {
            ArrayList<Object> list = new ArrayList<>();
            Type element = GsonType.argument(type, 0);
            for (JsonElement item : json.getAsJsonArray()) {
                list.add(deserialize(item, element));
            }
            return list;
        }
        if (raw == Set.class || raw == HashSet.class || raw == LinkedHashSet.class
                || raw == EnumSet.class || raw == TreeSet.class) {
            LinkedHashSet<Object> set = new LinkedHashSet<>();
            Type element = GsonType.argument(type, 0);
            for (JsonElement item : json.getAsJsonArray()) {
                set.add(deserialize(item, element));
            }
            return set;
        }
        if (raw == Map.class || raw == HashMap.class || raw == LinkedHashMap.class
                || raw == EnumMap.class || raw == TreeMap.class || raw == ConcurrentHashMap.class) {
            return map(json, GsonType.argument(type, 0), GsonType.argument(type, 1));
        }
        if (raw instanceof Class) {
            Class<?> type1 = (Class<?>) raw;
            if (json.isJsonPrimitive()) {
                Object constant = GsonBindings.constant(type1, json.getAsString());
                if (constant != null) {
                    return constant;
                }
            } else if (json.isJsonObject()) {
                Object bound = GsonBindings.read(type1, this, json.getAsJsonObject());
                if (bound != null) {
                    return bound;
                }
            }
        }
        throw new UnsupportedOperationException("Gson: unbound type");
    }

    /** A map: a JSON object by key text, or with `enableComplexMapKeySerialization` an array of pairs. */
    private Map<Object, Object> map(JsonElement json, Type key, Type value) {
        LinkedHashMap<Object, Object> map = new LinkedHashMap<>();
        if (json.isJsonArray()) {
            for (JsonElement pair : json.getAsJsonArray()) {
                JsonArray entry = pair.getAsJsonArray();
                map.put(deserialize(entry.get(0), key), deserialize(entry.get(1), value));
            }
            return map;
        }
        for (Map.Entry<String, JsonElement> entry : json.getAsJsonObject().entrySet()) {
            Object bound = key == String.class || key == Object.class
                    ? entry.getKey()
                    : deserialize(new JsonPrimitive(entry.getKey()), key);
            map.put(bound, deserialize(entry.getValue(), value));
        }
        return map;
    }

    /** Untyped JSON, as Gson's `ObjectTypeAdapter`: maps, lists, strings, `Double`s, booleans. */
    private static Object natural(JsonElement json) {
        if (json.isJsonNull()) {
            return null;
        }
        if (json.isJsonObject()) {
            LinkedHashMap<String, Object> map = new LinkedHashMap<>();
            for (Map.Entry<String, JsonElement> entry : json.getAsJsonObject().entrySet()) {
                map.put(entry.getKey(), natural(entry.getValue()));
            }
            return map;
        }
        if (json.isJsonArray()) {
            ArrayList<Object> list = new ArrayList<>();
            for (JsonElement item : json.getAsJsonArray()) {
                list.add(natural(item));
            }
            return list;
        }
        JsonPrimitive primitive = json.getAsJsonPrimitive();
        if (primitive.isBoolean()) {
            return Boolean.valueOf(primitive.getAsBoolean());
        }
        if (primitive.isNumber()) {
            return Double.valueOf(primitive.getAsDouble());
        }
        return primitive.getAsString();
    }

    // What the frontend's bindings call (see `GsonBindings`).

    /** The JSON name of a field: its `@SerializedName`, else the naming policy's. */
    public String fieldName(String field, String serialized) {
        return serialized != null ? serialized : naming.translate(field);
    }

    /** Whether a field is left out: not `@Expose`d with `exposedOnly`, or an exclusion's. */
    public boolean skipField(Class<?> declaring, String field, boolean exposed, boolean deserializing) {
        if (exposedOnly && !exposed) {
            return true;
        }
        ArrayList<ExclusionStrategy> exclusions = deserializing ? deserializationExclusions : serializationExclusions;
        if (exclusions.isEmpty()) {
            return false;
        }
        FieldAttributes attributes = new FieldAttributes(declaring, field);
        for (ExclusionStrategy exclusion : exclusions) {
            if (exclusion.shouldSkipField(attributes)) {
                return true;
            }
        }
        return false;
    }

    /**
     * A field's value from `json`, or `UNSET` when the JSON has none for it, or when it gives
     * null to a primitive field, as Gson's `ReflectiveTypeAdapterFactory` leaves those as the
     * constructor made them.
     */
    public Object readField(JsonObject json, Class<?> declaring, String field, String serialized,
            boolean exposed, boolean primitive, Type type) {
        if (skipField(declaring, field, exposed, true)) {
            return UNSET;
        }
        JsonElement value = json.get(fieldName(field, serialized));
        if (value == null) {
            return UNSET;
        }
        Object bound = deserialize(value, type);
        return bound == null && primitive ? UNSET : bound;
    }

    /** A field's value into `json`, left out when null, as without `serializeNulls`. */
    public void writeField(JsonObject json, Class<?> declaring, String field, String serialized,
            boolean exposed, Object value, Type type) {
        if (value == null || skipField(declaring, field, exposed, false)) {
            return;
        }
        json.add(fieldName(field, serialized), serialize(value, type));
    }

    // Writing.

    public JsonElement toJsonTree(Object src) {
        return serialize(src, (src == null || src instanceof Object[]) ? null : src.getClass());
    }

    public JsonElement toJsonTree(Object src, Type typeOfSrc) {
        return serialize(src, typeOfSrc);
    }

    public String toJson(Object src) {
        return toJson(toJsonTree(src));
    }

    public String toJson(Object src, Type typeOfSrc) {
        return toJson(serialize(src, typeOfSrc));
    }

    public void toJson(Object src, Appendable writer) {
        toJson(toJsonTree(src), writer);
    }

    public void toJson(Object src, Type typeOfSrc, Appendable writer) {
        toJson(serialize(src, typeOfSrc), writer);
    }

    public String toJson(JsonElement json) {
        StringBuilder out = new StringBuilder();
        writeTree(out, json, pretty, escapeHtml, 0);
        return out.toString();
    }

    public void toJson(JsonElement json, Appendable writer) {
        if (!(writer instanceof java.io.Writer)) {
            throw new UnsupportedOperationException("Appendable");
        }
        try {
            ((java.io.Writer) writer).write(toJson(json));
        } catch (java.io.IOException e) {
            throw new JsonParseException(e);
        }
    }

    /** `src` as a tree, as `type` (its runtime class when null). */
    public JsonElement serialize(Object src, Type type) {
        if (src == null) {
            return JsonNull.INSTANCE;
        }
        if (src instanceof Object[]) {
            if (type != null) {
                Object adapter = adapter(type);
                if (adapter instanceof JsonSerializer) {
                    @SuppressWarnings("unchecked")
                    JsonSerializer<Object> serializer = (JsonSerializer<Object>) adapter;
                    return serializer.serialize(src, type, context);
                }
                if (adapter instanceof TypeAdapter) {
                    @SuppressWarnings("unchecked")
                    TypeAdapter<Object> typed = (TypeAdapter<Object>) adapter;
                    return typed.toJsonTree(src);
                }
            }
            JsonArray array = new JsonArray();
            Type element = GsonType.argument(type, 0);
            for (Object item : (Object[]) src) {
                array.add(serialize(item, element));
            }
            return array;
        }
        Object adapter = adapter(type != null ? type : src.getClass());
        if (adapter == null && type != null) {
            adapter = adapter(src.getClass());
        }
        if (adapter instanceof JsonSerializer) {
            @SuppressWarnings("unchecked")
            JsonSerializer<Object> serializer = (JsonSerializer<Object>) adapter;
            return serializer.serialize(src, type != null ? type : src.getClass(), context);
        }
        if (adapter instanceof TypeAdapter) {
            @SuppressWarnings("unchecked")
            TypeAdapter<Object> typed = (TypeAdapter<Object>) adapter;
            return typed.toJsonTree(src);
        }
        if (!factories.isEmpty()) {
            TypeAdapter<?> made = factoryAdapter(type != null ? type : src.getClass());
            if (made != null) {
                @SuppressWarnings("unchecked")
                TypeAdapter<Object> typed = (TypeAdapter<Object>) made;
                return typed.toJsonTree(src);
            }
        }
        if (src instanceof JsonElement) {
            return (JsonElement) src;
        }
        if (src instanceof String) {
            return new JsonPrimitive((String) src);
        }
        if (src instanceof Boolean) {
            return new JsonPrimitive((Boolean) src);
        }
        if (src instanceof Character) {
            return new JsonPrimitive((Character) src);
        }
        if (src instanceof Number) {
            return new JsonPrimitive((Number) src);
        }
        if (src instanceof UUID) {
            return new JsonPrimitive(src.toString());
        }
        if (src instanceof Enum) {
            String name = GsonBindings.constantName(src);
            return new JsonPrimitive(name != null ? name : ((Enum<?>) src).name());
        }
        if (src instanceof Map) {
            JsonObject object = new JsonObject();
            Type value = GsonType.argument(type, 1);
            for (Map.Entry<?, ?> entry : ((Map<?, ?>) src).entrySet()) {
                Object key = entry.getKey();
                String name = key instanceof Enum ? serialize(key, null).getAsString() : String.valueOf(key);
                object.add(name, serialize(entry.getValue(), value));
            }
            return object;
        }
        if (src instanceof Iterable) {
            JsonArray array = new JsonArray();
            Type element = GsonType.argument(type, 0);
            for (Object item : (Iterable<?>) src) {
                array.add(serialize(item, element));
            }
            return array;
        }
        JsonObject object = new JsonObject();
        if (GsonBindings.write(src, this, object)) {
            return object;
        }
        throw new UnsupportedOperationException("Gson: unbound class");
    }

    public static int listSize(Object list) {
        return ((List<?>) list).size();
    }

    public static void populateArray(Object list, Object[] target) {
        List<?> items = (List<?>) list;
        for (int i = 0; i < target.length; i++) {
            target[i] = items.get(i);
        }
    }

    /** The tree as `JsonWriter` writes it. Null members of an object are left out. */
    static void writeTree(StringBuilder out, JsonElement json, boolean pretty, boolean html, int depth) {
        if (json == null || json.isJsonNull()) {
            out.append("null");
        } else if (json.isJsonPrimitive()) {
            JsonPrimitive primitive = json.getAsJsonPrimitive();
            if (primitive.isString()) {
                quote(out, primitive.getAsString(), html);
            } else if (primitive.isBoolean()) {
                out.append(primitive.getAsBoolean() ? "true" : "false");
            } else {
                out.append(primitive.numberText());
            }
        } else if (json.isJsonObject()) {
            boolean first = true;
            out.append('{');
            for (Map.Entry<String, JsonElement> entry : json.getAsJsonObject().entrySet()) {
                if (entry.getValue().isJsonNull()) {
                    continue;
                }
                if (!first) {
                    out.append(',');
                }
                first = false;
                newline(out, pretty, depth + 1);
                quote(out, entry.getKey(), html);
                out.append(pretty ? ": " : ":");
                writeTree(out, entry.getValue(), pretty, html, depth + 1);
            }
            if (!first) {
                newline(out, pretty, depth);
            }
            out.append('}');
        } else {
            JsonArray array = json.getAsJsonArray();
            out.append('[');
            for (int i = 0; i < array.size(); i++) {
                if (i > 0) {
                    out.append(',');
                }
                newline(out, pretty, depth + 1);
                writeTree(out, array.get(i), pretty, html, depth + 1);
            }
            if (array.size() > 0) {
                newline(out, pretty, depth);
            }
            out.append(']');
        }
    }

    private static void newline(StringBuilder out, boolean pretty, int depth) {
        if (pretty) {
            out.append('\n');
            for (int i = 0; i < depth; i++) {
                out.append("  ");
            }
        }
    }

    /** Gson's `JsonWriter.string`, with its HTML-safe replacements when `html`. */
    private static void quote(StringBuilder out, String text, boolean html) {
        out.append('"');
        for (int i = 0; i < text.length(); i++) {
            char c = text.charAt(i);
            switch (c) {
                case '"' -> out.append("\\\"");
                case '\\' -> out.append("\\\\");
                case '\t' -> out.append("\\t");
                case '\b' -> out.append("\\b");
                case '\n' -> out.append("\\n");
                case '\r' -> out.append("\\r");
                case '\f' -> out.append("\\f");
                default -> {
                    if (c < 0x20 || c == ' ' || c == ' '
                            || html && (c == '<' || c == '>' || c == '&' || c == '=' || c == '\'')) {
                        unicode(out, c);
                    } else {
                        out.append(c);
                    }
                }
            }
        }
        out.append('"');
    }

    private static void unicode(StringBuilder out, char c) {
        String hex = "0123456789abcdef";
        out.append("\\u");
        for (int shift = 12; shift >= 0; shift -= 4) {
            out.append(hex.charAt((c >> shift) & 15));
        }
    }

    // Parsing.

    static String read(Reader json) {
        StringBuilder text = new StringBuilder();
        try {
            for (int c = json.read(); c != -1; c = json.read()) {
                text.append((char) c);
            }
        } catch (java.io.IOException e) {
            throw new JsonParseException(e);
        }
        return text.toString();
    }

    /** JSON text as a tree; an empty document is `JsonNull`. */
    static JsonElement parseTree(String text) {
        Parser parser = new Parser(text);
        parser.skip();
        if (parser.at == text.length()) {
            return JsonNull.INSTANCE;
        }
        JsonElement value = parser.value();
        parser.skip();
        if (parser.at != text.length()) {
            throw new JsonSyntaxException("Use JsonReader.setLenient(true) to accept malformed JSON at " + parser.at);
        }
        return value;
    }

    /**
     * JSON as Gson's lenient `JsonReader` reads it for `JsonParser`: `//`, `#` and block
     * comments, and unquoted names and strings.
     */
    private static final class Parser {
        final String text;
        int at;

        Parser(String text) {
            this.text = text;
        }

        void skip() {
            while (at < text.length()) {
                char c = text.charAt(at);
                if (c == ' ' || c == '\t' || c == '\r' || c == '\n') {
                    at++;
                } else if (c == '#' || c == '/' && at + 1 < text.length() && text.charAt(at + 1) == '/') {
                    while (at < text.length() && text.charAt(at) != '\n') {
                        at++;
                    }
                } else if (c == '/' && at + 1 < text.length() && text.charAt(at + 1) == '*') {
                    int end = text.indexOf("*/", at + 2);
                    at = end < 0 ? text.length() : end + 2;
                } else {
                    return;
                }
            }
        }

        JsonSyntaxException error() {
            return new JsonSyntaxException("Malformed JSON at " + at);
        }

        void expect(char c) {
            skip();
            if (at >= text.length() || text.charAt(at) != c) {
                throw error();
            }
            at++;
        }

        JsonElement value() {
            skip();
            if (at >= text.length()) {
                throw error();
            }
            char c = text.charAt(at);
            if (c == '{') {
                at++;
                JsonObject object = new JsonObject();
                skip();
                if (at < text.length() && text.charAt(at) == '}') {
                    at++;
                    return object;
                }
                while (true) {
                    skip();
                    String key = name();
                    skip();
                    if (at < text.length() && (text.charAt(at) == ':' || text.charAt(at) == '=')) {
                        at++;
                    } else {
                        throw error();
                    }
                    object.add(key, value());
                    skip();
                    if (at < text.length() && (text.charAt(at) == ',' || text.charAt(at) == ';')) {
                        at++;
                        skip();
                        if (at < text.length() && text.charAt(at) == '}') {
                            at++;
                            return object;
                        }
                        continue;
                    }
                    expect('}');
                    return object;
                }
            }
            if (c == '[') {
                at++;
                JsonArray array = new JsonArray();
                skip();
                if (at < text.length() && text.charAt(at) == ']') {
                    at++;
                    return array;
                }
                while (true) {
                    array.add(value());
                    skip();
                    if (at < text.length() && (text.charAt(at) == ',' || text.charAt(at) == ';')) {
                        at++;
                        skip();
                        if (at < text.length() && text.charAt(at) == ']') {
                            at++;
                            return array;
                        }
                        continue;
                    }
                    expect(']');
                    return array;
                }
            }
            if (c == '"' || c == '\'') {
                return new JsonPrimitive(string(c));
            }
            int start = at;
            while (at < text.length() && ",:]}; \t\r\n=#/".indexOf(text.charAt(at)) < 0) {
                at++;
            }
            String word = text.substring(start, at);
            if (word.isEmpty()) {
                throw error();
            }
            if (word.equals("true") || word.equals("false")) {
                return new JsonPrimitive(Boolean.valueOf(word.equals("true")));
            }
            if (word.equals("null")) {
                return JsonNull.INSTANCE;
            }
            if (number(word)) {
                return JsonPrimitive.parsedNumber(word);
            }
            return new JsonPrimitive(word);
        }

        static boolean number(String word) {
            int i = 0;
            if (word.charAt(0) == '-') {
                i++;
            }
            boolean digits = false;
            for (; i < word.length(); i++) {
                char c = word.charAt(i);
                if (c >= '0' && c <= '9') {
                    digits = true;
                } else if (c != '.' && c != 'e' && c != 'E' && c != '+' && c != '-') {
                    return false;
                }
            }
            return digits;
        }

        String name() {
            char c = text.charAt(at);
            if (c == '"' || c == '\'') {
                return string(c);
            }
            int start = at;
            while (at < text.length() && ",:]}; \t\r\n=#/{[".indexOf(text.charAt(at)) < 0) {
                at++;
            }
            if (start == at) {
                throw error();
            }
            return text.substring(start, at);
        }

        String string(char quote) {
            at++;
            StringBuilder out = new StringBuilder();
            while (at < text.length() && text.charAt(at) != quote) {
                char c = text.charAt(at++);
                if (c == '\\') {
                    char e = text.charAt(at++);
                    switch (e) {
                        case 'n' -> out.append('\n');
                        case 't' -> out.append('\t');
                        case 'r' -> out.append('\r');
                        case 'b' -> out.append('\b');
                        case 'f' -> out.append('\f');
                        case 'u' -> {
                            int unit = 0;
                            for (int end = at + 4; at < end; at++) {
                                unit = unit * 16 + "0123456789abcdef".indexOf(Character.toLowerCase(text.charAt(at)));
                            }
                            out.append((char) unit);
                        }
                        default -> out.append(e);
                    }
                } else {
                    out.append(c);
                }
            }
            if (at >= text.length()) {
                throw error();
            }
            at++;
            return out.toString();
        }
    }
}
