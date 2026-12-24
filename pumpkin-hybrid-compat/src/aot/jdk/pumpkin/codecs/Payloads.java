/*
 * What the host calls to turn a mod's values into data and back with its own codecs: payloads
 * and item components.
 */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import net.minecraft.core.RegistryAccess;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.Tag;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;

public final class Payloads {
    private Payloads() {}

    public static CustomPacketPayload.Type<?> type(CustomPacketPayload payload) {
        return payload.type();
    }

    public static byte[] encode(StreamCodec<ByteBuf, Object> codec, Object payload, RegistryAccess registries) {
        ByteBuf bytes = Unpooled.buffer();
        codec.encode(new RegistryFriendlyByteBuf(bytes, registries), payload);
        byte[] out = new byte[bytes.readableBytes()];
        bytes.readBytes(out);
        return out;
    }

    public static Object decode(StreamCodec<ByteBuf, Object> codec, byte[] bytes, RegistryAccess registries) {
        return codec.decode(new RegistryFriendlyByteBuf(Unpooled.wrappedBuffer(bytes), registries));
    }

    /** The data of the value that `bytes` are, or null when they are not a whole one. */
    public static Tag data(StreamCodec<ByteBuf, Object> stream, Codec<Object> codec, byte[] bytes, RegistryAccess registries) {
        try {
            return write(codec, decode(stream, bytes, registries), registries);
        } catch (RuntimeException incomplete) {
            return null;
        }
    }

    /** `value` as its codec's data, or null when it has none. */
    public static Tag write(Codec<Object> codec, Object value, RegistryAccess registries) {
        return codec.encodeStart(HolderLookup_Provider.createSerializationContext(registries, NbtOps.INSTANCE), value)
            .result().orElse(null);
    }

    /** The value a codec reads from `data`, or null when it reads none. */
    public static Object read(Codec<Object> codec, Tag data, RegistryAccess registries) {
        return codec.parse(HolderLookup_Provider.createSerializationContext(registries, NbtOps.INSTANCE), data)
            .result().orElse(null);
    }
}
