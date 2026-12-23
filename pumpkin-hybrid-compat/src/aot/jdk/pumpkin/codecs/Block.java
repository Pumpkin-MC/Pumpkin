/*
 * What entities do on a block, and `Block`'s codecs, which only the world generator's data and block predicates read: a block is
 * made from its class's own properties. See `HostCodec`.
 */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.MapCodec;
import com.mojang.serialization.codecs.RecordCodecBuilder;
import java.util.function.Function;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockBehaviour;
import net.minecraft.world.phys.Vec3;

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

    // What walking and falling on a block does.
    // shortcut: vanilla's block classes alone; a mod's block that overrides these is taken for a
    // plain one until the calls go through its own class.
    public static void fallOn(
            net.minecraft.world.level.block.Block block, net.minecraft.world.level.Level level,
            net.minecraft.world.level.block.state.BlockState state, net.minecraft.core.BlockPos at, Entity entity, float distance) {
        float share = 1.0F;
        if (block == Blocks.HAY_BLOCK || block == Blocks.HONEY_BLOCK) {
            share = 0.2F;
        } else if (block == Blocks.SLIME_BLOCK && !entity.isSuppressingBounce()) {
            share = 0.0F;
        }
        entity.causeFallDamage(distance, share, Level.damageSources(level).fall());
    }

    public static void stepOn(
            net.minecraft.world.level.block.Block block, net.minecraft.world.level.Level level, net.minecraft.core.BlockPos at,
            net.minecraft.world.level.block.state.BlockState state, Entity entity) {}

    public static void updateEntityAfterFallOn(
            net.minecraft.world.level.block.Block block, net.minecraft.world.level.BlockGetter level, Entity entity) {
        Vec3 moved = entity.getDeltaMovement();
        if (block == Blocks.SLIME_BLOCK && !entity.isSuppressingBounce() && moved.y < 0) {
            entity.setDeltaMovement(moved.x, -moved.y * (entity instanceof LivingEntity ? 1.0 : 0.8), moved.z);
        } else {
            entity.setDeltaMovement(moved.x, 0.0, moved.z);
        }
    }
}
