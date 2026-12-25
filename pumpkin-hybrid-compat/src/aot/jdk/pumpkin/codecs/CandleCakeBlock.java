/* Whether a cake's candle can be lit. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.tags.BlockTags;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;

public final class CandleCakeBlock {
    private CandleCakeBlock() {}

    public static boolean canLight(BlockState state) {
        return state.is(BlockTags.CANDLE_CAKES) && state.hasProperty(BlockStateProperties.LIT) && !state.getValue(BlockStateProperties.LIT);
    }
}
