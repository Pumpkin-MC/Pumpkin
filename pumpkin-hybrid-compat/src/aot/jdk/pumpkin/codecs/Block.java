/*
 * `Block`'s codecs, which only the world generator's data and block predicates read: a block is
 * made from its class's own properties. See `HostCodec`.
 */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.MapCodec;
import com.mojang.serialization.codecs.RecordCodecBuilder;
import java.util.function.Function;
import net.minecraft.world.level.block.state.BlockBehaviour;

public final class Block {
    private static final Codec<BlockBehaviour.Properties> PROPERTIES =
        Codec.unit(() -> BlockBehaviour.Properties.of());

    private Block() {}

    public static <B extends net.minecraft.world.level.block.Block>
            RecordCodecBuilder<B, BlockBehaviour.Properties> propertiesCodec() {
        return PROPERTIES.fieldOf("properties").forGetter(block -> null);
    }

    public static <B extends net.minecraft.world.level.block.Block> MapCodec<B> simpleCodec(
            Function<BlockBehaviour.Properties, B> maker) {
        return PROPERTIES.fieldOf("properties").xmap(maker, block -> null);
    }
}
