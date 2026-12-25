/* A block state's queries that vanilla builds from others. See `HostCodec`. */
package pumpkin.codecs;

import java.util.Optional;
import net.minecraft.world.level.block.state.properties.Property;

public final class BlockState {
    private BlockState() {}

    public static <T extends Comparable<T>> Optional<T> getOptionalValue(
        net.minecraft.world.level.block.state.BlockState state, Property<T> property) {
        return state.hasProperty(property) ? Optional.of(state.getValue(property)) : Optional.empty();
    }
}
