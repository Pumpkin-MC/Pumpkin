/*
 * Minecraft's record of a point of interest, which `pumpkin.codecs.PoiManager` makes of what the
 * server finds. shortcut: no tickets, as the server's are not known here; add them when a mod takes one.
 */
package net.minecraft.world.entity.ai.village.poi;

import net.minecraft.core.BlockPos;
import net.minecraft.core.Holder;

public class PoiRecord {
    private final BlockPos pos;
    private final Holder<PoiType> poiType;

    public PoiRecord(BlockPos pos, Holder<PoiType> poiType, Runnable setDirty) {
        this.pos = pos;
        this.poiType = poiType;
    }

    public BlockPos getPos() {
        return pos;
    }

    public Holder<PoiType> getPoiType() {
        return poiType;
    }

    @Override
    public boolean equals(Object other) {
        return other instanceof PoiRecord record && pos.equals(record.pos);
    }

    @Override
    public int hashCode() {
        return pos.hashCode();
    }
}
