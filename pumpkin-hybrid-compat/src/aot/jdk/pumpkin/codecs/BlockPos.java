/* `BlockPos`' codecs. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import io.netty.buffer.ByteBuf;
import java.util.List;
import net.minecraft.network.codec.StreamCodec;

public final class BlockPos {
    public static final Codec<net.minecraft.core.BlockPos> CODEC = Codec.INT.listOf().comapFlatMap(
        list -> list.size() == 3
            ? DataResult.success(new net.minecraft.core.BlockPos(list.get(0), list.get(1), list.get(2)))
            : DataResult.error(() -> "Input is not a list of 3 ints"),
        at -> List.of(at.getX(), at.getY(), at.getZ())).stable();
    public static final StreamCodec<ByteBuf, net.minecraft.core.BlockPos> STREAM_CODEC = StreamCodec.of(
        (buffer, at) -> buffer.writeLong(at.asLong()),
        buffer -> net.minecraft.core.BlockPos.of(buffer.readLong()));

    private BlockPos() {}
}
