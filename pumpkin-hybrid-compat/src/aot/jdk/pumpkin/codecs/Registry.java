/* A registry's `byNameCodec` and tags, over what the host answers of it. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import java.util.Optional;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderSet;
import net.minecraft.tags.TagKey;
import pumpkin.library.HostLevel;

public final class Registry {
    private Registry() {}

    @SuppressWarnings("unchecked")
    public static <T> Optional<HolderSet.Named<T>> getTag(net.minecraft.core.Registry<T> registry, TagKey<T> tag) {
        return Optional.ofNullable((HolderSet.Named<T>) HostLevel.tag(registry, tag));
    }

    /** The same, of the holders. */
    public static <T> Codec<Holder<T>> holderByNameCodec(net.minecraft.core.Registry<T> registry) {
        return ResourceLocation.CODEC.flatXmap(
            id -> registry.getHolder(id)
                .<DataResult<Holder<T>>>map(DataResult::success)
                .orElseGet(() -> DataResult.error(() -> "Unknown registry key in " + registry.key() + ": " + id)),
            holder -> holder.unwrapKey()
                .map(key -> DataResult.success(key.location()))
                .orElseGet(() -> DataResult.error(() -> "Unknown registry element in " + registry.key() + ":" + holder)));
    }

    public static <T> Codec<T> byNameCodec(net.minecraft.core.Registry<T> registry) {
        return ResourceLocation.CODEC.flatXmap(
            id -> registry.containsKey(id)
                ? DataResult.success(registry.get(id))
                : DataResult.error(() -> "Unknown registry key in " + registry.key() + ": " + id),
            value -> {
                net.minecraft.resources.ResourceLocation id = registry.getKey(value);
                return id == null
                    ? DataResult.error(() -> "Unknown registry element in " + registry.key() + ":" + value)
                    : DataResult.success(id);
            });
    }
}
