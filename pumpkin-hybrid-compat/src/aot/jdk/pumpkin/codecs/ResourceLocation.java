/* `ResourceLocation`'s codecs. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import io.netty.buffer.ByteBuf;
import net.minecraft.network.codec.ByteBufCodecs;
import net.minecraft.network.codec.StreamCodec;

public final class ResourceLocation {
    public static final Codec<net.minecraft.resources.ResourceLocation> CODEC =
        Codec.STRING.comapFlatMap(text -> read(text), id -> id.toString()).stable();
    public static final StreamCodec<ByteBuf, net.minecraft.resources.ResourceLocation> STREAM_CODEC =
        ByteBufCodecs.STRING_UTF8.map(text -> net.minecraft.resources.ResourceLocation.parse(text), id -> id.toString());

    private ResourceLocation() {}

    public static DataResult<net.minecraft.resources.ResourceLocation> read(String text) {
        net.minecraft.resources.ResourceLocation id = net.minecraft.resources.ResourceLocation.tryParse(text);
        return id == null
            ? DataResult.error(() -> "Not a valid resource location: " + text)
            : DataResult.success(id);
    }
}
