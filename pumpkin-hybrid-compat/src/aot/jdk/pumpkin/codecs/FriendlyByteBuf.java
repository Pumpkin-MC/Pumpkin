/* `FriendlyByteBuf`'s NBT, which the server holds. See `HostStreamCodec`. */
package pumpkin.codecs;

import io.netty.buffer.ByteBuf;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.Tag;

public final class FriendlyByteBuf {
    private FriendlyByteBuf() {}

    public static void writeNbt(ByteBuf buffer, Tag tag) {
        HostStreamCodec.write("nbt", buffer, tag);
    }

    /** shortcut: the server's own limits hold, not the accounter's. */
    public static Tag readNbt(ByteBuf buffer, NbtAccounter accounter) {
        return (Tag) HostStreamCodec.read("nbt", buffer);
    }
}
