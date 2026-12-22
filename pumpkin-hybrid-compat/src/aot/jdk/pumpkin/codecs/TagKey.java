/* `TagKey`'s codecs. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import net.minecraft.core.Registry;
import net.minecraft.resources.ResourceKey;

public final class TagKey {
    private TagKey() {}

    public static <T> Codec<net.minecraft.tags.TagKey<T>> codec(ResourceKey<? extends Registry<T>> registry) {
        return ResourceLocation.CODEC.xmap(id -> net.minecraft.tags.TagKey.create(registry, id), tag -> tag.location());
    }

    public static <T> Codec<net.minecraft.tags.TagKey<T>> hashedCodec(ResourceKey<? extends Registry<T>> registry) {
        return Codec.STRING.comapFlatMap(
            text -> text.startsWith("#")
                ? ResourceLocation.read(text.substring(1)).map(id -> net.minecraft.tags.TagKey.create(registry, id))
                : DataResult.error(() -> "Not a tag id"),
            tag -> "#" + tag.location());
    }
}
