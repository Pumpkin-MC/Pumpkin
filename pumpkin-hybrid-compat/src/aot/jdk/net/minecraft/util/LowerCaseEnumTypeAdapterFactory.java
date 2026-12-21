package net.minecraft.util;

import com.google.gson.Gson;
import com.google.gson.JsonElement;
import com.google.gson.JsonNull;
import com.google.gson.JsonPrimitive;
import com.google.gson.TypeAdapter;
import com.google.gson.TypeAdapterFactory;
import com.google.gson.reflect.TypeToken;
import pumpkin.library.GsonBindings;

public class LowerCaseEnumTypeAdapterFactory implements TypeAdapterFactory {
    public LowerCaseEnumTypeAdapterFactory() {}

    @Override
    public <T> TypeAdapter<T> create(Gson gson, TypeToken<T> type) {
        if (type == null || type.getRawType() == null || !GsonBindings.isEnum(type.getRawType())) {
            return null;
        }
        return new EnumAdapter<>(type.getRawType());
    }

    private static final class EnumAdapter<T> extends TypeAdapter<T> {
        private final Class<?> raw;

        EnumAdapter(Class<?> raw) {
            this.raw = raw;
        }

        @Override
        @SuppressWarnings("unchecked")
        public T fromJsonTree(JsonElement json) {
            if (json == null || json.isJsonNull()) {
                return null;
            }
            return (T) GsonBindings.constantIgnoreCase(raw, json.getAsString());
        }

        @Override
        public JsonElement toJsonTree(T value) {
            if (value == null) {
                return JsonNull.INSTANCE;
            }
            String name = GsonBindings.constantName(value);
            return new JsonPrimitive((name != null ? name : value.toString()).toLowerCase());
        }
    }
}
