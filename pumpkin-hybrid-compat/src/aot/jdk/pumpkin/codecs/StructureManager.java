/* What a mod asks about the structures of a chunk, over `HostLevel`. See `HostCodec`. */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.levelgen.structure.Structure;
import net.minecraft.world.level.levelgen.structure.StructureStart;
import pumpkin.library.HostLevel;

public final class StructureManager {
    private StructureManager() {}

    // shortcut: a start is its structure, once for each structure; give its pieces when a mod reads them.
    @SuppressWarnings("unchecked")
    public static List<StructureStart> startsForStructure(
        net.minecraft.world.level.StructureManager structures, ChunkPos chunk, Predicate<Structure> wanted) {
        List<Object> found = new ArrayList<>();
        for (Object structure : HostLevel.structures(structures, chunk.x, chunk.z)) {
            if (((Predicate<Object>) (Object) wanted).test(structure)) {
                found.add(structure);
            }
        }
        return (List<StructureStart>) (Object) found;
    }
}
