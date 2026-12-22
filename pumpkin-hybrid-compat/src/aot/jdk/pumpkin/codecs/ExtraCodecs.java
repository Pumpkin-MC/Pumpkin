/*
 * `ExtraCodecs`' fields that need no other library. See `HostCodec`: the class itself also
 * holds the codecs of JOML's and Mojang's account types.
 */
package pumpkin.codecs;

import com.mojang.datafixers.util.Pair;
import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.DynamicOps;
import java.util.function.IntFunction;
import java.util.function.ToIntFunction;

public final class ExtraCodecs {
    public static final Codec<Integer> NON_NEGATIVE_INT = ints(0, Integer.MAX_VALUE, "Value must be non-negative: ");
    public static final Codec<Integer> POSITIVE_INT = ints(1, Integer.MAX_VALUE, "Value must be positive: ");
    public static final Codec<Integer> UNSIGNED_BYTE = Codec.BYTE.flatComapMap(
        value -> value & 255,
        value -> value > 255
            ? DataResult.error(() -> "Unsigned byte was too large: " + value + " > 255")
            : DataResult.success(value.byteValue()));
    public static final Codec<Float> POSITIVE_FLOAT = Codec.FLOAT.validate(value ->
        value > 0 && value <= Float.MAX_VALUE
            ? DataResult.success(value)
            : DataResult.error(() -> "Value must be positive: " + value));
    public static final Codec<String> NON_EMPTY_STRING = Codec.STRING.validate(value ->
        value.isEmpty() ? DataResult.error(() -> "Expected non-empty string") : DataResult.success(value));
    public static final Codec<net.minecraft.util.ExtraCodecs.TagOrElementLocation> TAG_OR_ELEMENT_ID =
        Codec.STRING.comapFlatMap(
            text -> text.startsWith("#")
                ? ResourceLocation.read(text.substring(1))
                    .map(id -> new net.minecraft.util.ExtraCodecs.TagOrElementLocation(id, true))
                : ResourceLocation.read(text)
                    .map(id -> new net.minecraft.util.ExtraCodecs.TagOrElementLocation(id, false)),
            value -> value.tag() ? "#" + value.id() : value.id().toString());

    private ExtraCodecs() {}

    private static Codec<Integer> ints(int least, int most, String message) {
        return Codec.INT.validate(value -> value >= least && value <= most
            ? DataResult.success(value)
            : DataResult.error(() -> message + value));
    }

    public static Codec<Integer> intRange(int least, int most) {
        return ints(least, most, "Value must be within range [" + least + ";" + most + "]: ");
    }

    public static <E> Codec<E> idResolverCodec(ToIntFunction<E> idOf, IntFunction<E> byId, int none) {
        return Codec.INT.flatXmap(
            id -> {
                E value = byId.apply(id);
                return value == null ? DataResult.error(() -> "Unknown element id: " + id) : DataResult.success(value);
            },
            value -> {
                int id = idOf.applyAsInt(value);
                return id == none
                    ? DataResult.error(() -> "Element with unknown id: " + value)
                    : DataResult.success(id);
            });
    }

    public static <E> Codec<E> orCompressed(Codec<E> normal, Codec<E> compressed) {
        return new Codec<E>() {
            @Override
            public <T> DataResult<T> encode(E value, DynamicOps<T> ops, T prefix) {
                return (ops.compressMaps() ? compressed : normal).encode(value, ops, prefix);
            }

            @Override
            public <T> DataResult<Pair<E, T>> decode(DynamicOps<T> ops, T input) {
                return (ops.compressMaps() ? compressed : normal).decode(ops, input);
            }
        };
    }
}
