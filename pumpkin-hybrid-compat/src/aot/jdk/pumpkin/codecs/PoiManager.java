/* A level's points of interest, over `HostLevel`, which looks at the blocks. See `HostCodec`. */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;
import java.util.stream.Stream;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;
import net.minecraft.world.entity.ai.village.poi.PoiManager.Occupancy;
import net.minecraft.world.entity.ai.village.poi.PoiRecord;
import net.minecraft.world.entity.ai.village.poi.PoiType;
import net.minecraft.world.level.block.state.BlockState;
import pumpkin.library.HostLevel;

public final class PoiManager {
    private PoiManager() {}

    // shortcut: whatever its occupancy, as no ticket is known here; ask the engine's storage when a mod wants a free one.
    public static Stream<BlockPos> findAll(
        net.minecraft.world.entity.ai.village.poi.PoiManager pois,
        Predicate<Holder<PoiType>> types,
        Predicate<BlockPos> wanted,
        BlockPos center,
        int radius,
        Occupancy occupancy) {
        return within(pois, types, center, radius).stream().filter(wanted);
    }

    /** A record is its position. */
    @SuppressWarnings("unchecked")
    public static Stream<PoiRecord> getInRange(
        net.minecraft.world.entity.ai.village.poi.PoiManager pois,
        Predicate<Holder<PoiType>> types,
        BlockPos center,
        int radius,
        Occupancy occupancy) {
        return ((List<PoiRecord>) (Object) within(pois, types, center, radius)).stream();
    }

    private static List<BlockPos> within(Object pois, Predicate<Holder<PoiType>> types, BlockPos center, int radius) {
        List<BlockPos> found = new ArrayList<>();
        for (Holder<PoiType> type : HostLevel.poiTypes()) {
            if (types.test(type)) {
                found.addAll(HostLevel.pois(pois, type, states(type.value()), center, radius));
            }
        }
        return found;
    }

    private static Object[] states(PoiType type) {
        if (type == null) {
            return null;
        }
        List<Object> states = new ArrayList<>();
        for (BlockState state : type.matchingStates()) {
            states.add(state);
        }
        return states.toArray();
    }
}
