/* A hive's occupants, which the engine keeps by their tags. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.block.entity.BeehiveBlockEntity.Occupant;
import pumpkin.library.HostLevel;

public final class BeehiveBlockEntity {
    private BeehiveBlockEntity() {}

    // shortcut: a real bee's flower is not taken; the engine's own bees enter by themselves.
    public static void addOccupant(net.minecraft.world.level.block.entity.BeehiveBlockEntity hive, Entity entity) {
        if (hive.isFull()) {
            return;
        }
        entity.stopRiding();
        entity.ejectPassengers();
        storeBee(hive, Occupant.of(entity));
        entity.discard();
    }

    public static void storeBee(net.minecraft.world.level.block.entity.BeehiveBlockEntity hive, Occupant occupant) {
        HostLevel.storeBee(hive, occupant.entityData().copyTag(), occupant.ticksInHive(), occupant.minTicksInHive());
    }
}
