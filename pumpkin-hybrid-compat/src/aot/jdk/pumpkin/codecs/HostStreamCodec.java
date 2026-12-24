/*
 * The network codec of an object the server holds, as `ItemStack.STREAM_CODEC`: the host
 * writes and reads its bytes. See `HostCodec`.
 */
package pumpkin.codecs;

import io.netty.buffer.ByteBuf;
import net.minecraft.network.codec.StreamCodec;
import pumpkin.library.HostCodecs;

public final class HostStreamCodec implements StreamCodec<ByteBuf, Object> {
    private final String type;

    private HostStreamCodec(String type) {
        this.type = type;
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    public static StreamCodec<ByteBuf, Object> of(String type) {
        // `ComponentSerialization`'s optional ones hold the text in Java's `Optional`.
        if (type.startsWith("ComponentSerialization.") && type.contains("OPTIONAL_")) {
            return (StreamCodec) net.minecraft.network.codec.ByteBufCodecs.optional(of(type.replace("OPTIONAL_", "")));
        }
        return new HostStreamCodec(type);
    }

    @Override
    public Object decode(ByteBuf buffer) {
        return read(type, buffer);
    }

    @Override
    public void encode(ByteBuf buffer, Object value) {
        write(type, buffer, value);
    }

    static Object read(String type, ByteBuf buffer) {
        int start = buffer.readerIndex();
        byte[] rest = new byte[buffer.readableBytes()];
        buffer.readBytes(rest);
        Object value = HostCodecs.fromBytes(type, rest);
        int used = HostCodecs.bytesRead();
        if (used < 0) {
            throw new IllegalStateException("Failed to decode " + type);
        }
        buffer.readerIndex(start + used);
        return value;
    }

    static void write(String type, ByteBuf buffer, Object value) {
        byte[] bytes = HostCodecs.toBytes(type, value);
        if (bytes == null) {
            throw new IllegalStateException("Failed to encode " + type + " '" + value + "'");
        }
        buffer.writeBytes(bytes);
    }
}
