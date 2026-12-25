/* Whether a campfire can be lit. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.tags.BlockTags;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;

public final class CampfireBlock {
    private CampfireBlock() {}

    public static boolean canLight(BlockState state) {
        return state.is(BlockTags.CAMPFIRES) && state.hasProperty(BlockStateProperties.LIT) && !state.getValue(BlockStateProperties.WATERLOGGED) && !state.getValue(BlockStateProperties.LIT);
    }
}
