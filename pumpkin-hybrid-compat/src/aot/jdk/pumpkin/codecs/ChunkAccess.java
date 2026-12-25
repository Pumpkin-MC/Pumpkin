/* A chunk's structures, over `HostLevel`. See `HostCodec`. */
package pumpkin.codecs;

import it.unimi.dsi.fastutil.longs.LongSet;
import java.util.LinkedHashMap;
import java.util.Map;
import net.minecraft.world.level.levelgen.structure.Structure;
import pumpkin.library.HostLevel;

public final class ChunkAccess {
    private ChunkAccess() {}

    // shortcut: only the structures, without the chunks where they start (null); list them when a mod reads them.
    @SuppressWarnings("unchecked")
    public static Map<Structure, LongSet> getAllReferences(net.minecraft.world.level.chunk.ChunkAccess chunk) {
        Map<Object, LongSet> found = new LinkedHashMap<>();
        for (Object structure : HostLevel.structures(chunk, chunk.getPos().x, chunk.getPos().z)) {
            found.put(structure, null);
        }
        return (Map<Structure, LongSet>) (Object) found;
    }
}
