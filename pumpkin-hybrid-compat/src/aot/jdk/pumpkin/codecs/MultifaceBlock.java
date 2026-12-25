/* The property of a face of vines and veins. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.core.Direction;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.block.state.properties.BooleanProperty;

public final class MultifaceBlock {
    private MultifaceBlock() {}

    public static BooleanProperty getFaceProperty(Direction side) {
        return switch (side) {
            case DOWN -> BlockStateProperties.DOWN;
            case UP -> BlockStateProperties.UP;
            case NORTH -> BlockStateProperties.NORTH;
            case SOUTH -> BlockStateProperties.SOUTH;
            case WEST -> BlockStateProperties.WEST;
            case EAST -> BlockStateProperties.EAST;
        };
    }
}
