/* `Containers`: what a container of the module's drops, stack by stack. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.core.BlockPos;
import net.minecraft.world.Container;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.state.BlockState;

public final class Containers {
    private Containers() {}

    public static void dropContents(Level level, BlockPos pos, Container container) {
        drop(level, pos.getX(), pos.getY(), pos.getZ(), container);
    }

    public static void dropContents(Level level, Entity entity, Container container) {
        drop(level, entity.getX(), entity.getY(), entity.getZ(), container);
    }

    private static void drop(Level level, double x, double y, double z, Container container) {
        for (int i = 0; i < container.getContainerSize(); i++) {
            net.minecraft.world.Containers.dropItemStack(level, x, y, z, container.getItem(i));
        }
    }

    public static void dropContentsOnDestroy(BlockState state, BlockState next, Level level, BlockPos pos) {
        if (!state.is(next.getBlock()) && level.getBlockEntity(pos) instanceof Container container) {
            dropContents(level, pos, container);
            level.updateNeighbourForOutputSignal(pos, state.getBlock());
        }
    }
}
