/* `StringRepresentable`'s codecs over a mod's own enums. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import java.util.HashMap;
import java.util.function.Function;
import java.util.function.Supplier;

public final class StringRepresentable {
    private StringRepresentable() {}

    private static <T extends net.minecraft.util.StringRepresentable> Function<String, T> lookup(
            T[] values, Function<String, String> key) {
        HashMap<String, T> named = new HashMap<>();
        for (T value : values) {
            named.put(key.apply(value.getSerializedName()), value);
        }
        return name -> name == null ? null : named.get(name);
    }

    public static <E extends Enum<E> & net.minecraft.util.StringRepresentable>
            net.minecraft.util.StringRepresentable.EnumCodec<E> fromEnum(Supplier<E[]> values) {
        return fromEnumWithMapping(values, name -> name);
    }

    public static <E extends Enum<E> & net.minecraft.util.StringRepresentable>
            net.minecraft.util.StringRepresentable.EnumCodec<E> fromEnumWithMapping(
            Supplier<E[]> values, Function<String, String> key) {
        E[] all = values.get();
        return new net.minecraft.util.StringRepresentable.EnumCodec<>(all, lookup(all, key));
    }

    public static <T extends net.minecraft.util.StringRepresentable> Codec<T> fromValues(Supplier<T[]> values) {
        T[] all = values.get();
        return new net.minecraft.util.StringRepresentable.StringRepresentableCodec<>(all, lookup(all, name -> name), value -> {
            for (int i = 0; i < all.length; i++) {
                if (all[i] == value) {
                    return i;
                }
            }
            return -1;
        });
    }
}
