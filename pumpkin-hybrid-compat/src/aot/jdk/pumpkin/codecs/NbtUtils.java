/* `NbtUtils`' positions. See `HostCodec`. */
package pumpkin.codecs;

import java.util.Optional;
import net.minecraft.core.BlockPos;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.IntArrayTag;
import net.minecraft.nbt.Tag;

public final class NbtUtils {
    private NbtUtils() {}

    public static Tag writeBlockPos(BlockPos at) {
        return new IntArrayTag(new int[] {at.getX(), at.getY(), at.getZ()});
    }

    public static Optional<BlockPos> readBlockPos(CompoundTag tag, String key) {
        int[] parts = tag.getIntArray(key);
        return parts.length == 3 ? Optional.of(new BlockPos(parts[0], parts[1], parts[2])) : Optional.empty();
    }
}
