/* Whether a candle can be lit. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.tags.BlockTags;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;

public final class CandleBlock {
    private CandleBlock() {}

    public static boolean canLight(BlockState state) {
        return state.is(BlockTags.CANDLES) && state.hasProperty(BlockStateProperties.LIT) && !state.getValue(BlockStateProperties.WATERLOGGED) && !state.getValue(BlockStateProperties.LIT);
    }
}
