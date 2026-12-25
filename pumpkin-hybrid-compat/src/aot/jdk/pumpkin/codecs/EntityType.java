/* Entities made from their tags. See `HostCodec`. */
package pumpkin.codecs;

import java.util.function.Function;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.level.Level;
import pumpkin.library.HostLevel;

public final class EntityType {
    private EntityType() {}

    // shortcut: a mod's entities only and without what rides them; add it when a mod loads riders.
    public static Entity loadEntityRecursive(CompoundTag tag, Level level, Function<Entity, Entity> then) {
        Entity made = HostLevel.create(level, tag.getString("id"));
        if (made == null) {
            return null;
        }
        made.load(tag);
        return then.apply(made);
    }
}
