/* Gson's `GsonBuilder` as the general frontend models it: see `Gson`. */
package com.google.gson;

import java.lang.reflect.Type;
import java.util.ArrayList;

public final class GsonBuilder {
    boolean pretty;
    boolean escapeHtml = true;
    boolean exposedOnly;
    FieldNamingPolicy naming = FieldNamingPolicy.IDENTITY;
    final ArrayList<Object[]> adapters = new ArrayList<>();
    final ArrayList<TypeAdapterFactory> factories = new ArrayList<>();
    final ArrayList<ExclusionStrategy> deserializationExclusions = new ArrayList<>();
    final ArrayList<ExclusionStrategy> serializationExclusions = new ArrayList<>();

    public GsonBuilder() {}

    GsonBuilder(Gson gson) {
        pretty = gson.pretty;
        escapeHtml = gson.escapeHtml;
        exposedOnly = gson.exposedOnly;
        naming = gson.naming;
        adapters.addAll(gson.adapters);
        factories.addAll(gson.factories);
        deserializationExclusions.addAll(gson.deserializationExclusions);
        serializationExclusions.addAll(gson.serializationExclusions);
    }

    public GsonBuilder setPrettyPrinting() {
        pretty = true;
        return this;
    }

    public GsonBuilder disableHtmlEscaping() {
        escapeHtml = false;
        return this;
    }

    public GsonBuilder excludeFieldsWithoutExposeAnnotation() {
        exposedOnly = true;
        return this;
    }

    /** The tree reader is always lenient. */
    public GsonBuilder setLenient() {
        return this;
    }

    /** Maps with object keys read and write as arrays of pairs; maps by text read either. */
    public GsonBuilder enableComplexMapKeySerialization() {
        return this;
    }

    public GsonBuilder setFieldNamingPolicy(FieldNamingPolicy policy) {
        naming = policy;
        return this;
    }

    public GsonBuilder registerTypeAdapter(Type type, Object typeAdapter) {
        adapters.add(new Object[] {type, typeAdapter});
        return this;
    }

    public GsonBuilder registerTypeAdapterFactory(TypeAdapterFactory factory) {
        factories.add(factory);
        return this;
    }

    public GsonBuilder addDeserializationExclusionStrategy(ExclusionStrategy strategy) {
        deserializationExclusions.add(strategy);
        return this;
    }

    public GsonBuilder addSerializationExclusionStrategy(ExclusionStrategy strategy) {
        serializationExclusions.add(strategy);
        return this;
    }

    public GsonBuilder setExclusionStrategies(ExclusionStrategy... strategies) {
        for (ExclusionStrategy strategy : strategies) {
            deserializationExclusions.add(strategy);
            serializationExclusions.add(strategy);
        }
        return this;
    }

    public Gson create() {
        return new Gson(this);
    }
}
