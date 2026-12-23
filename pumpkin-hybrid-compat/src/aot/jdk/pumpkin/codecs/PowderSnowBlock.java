/* `PowderSnowBlock.canEntityWalkOnPowderSnow`. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.tags.EntityTypeTags;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.item.Items;

public final class PowderSnowBlock {
    private PowderSnowBlock() {}

    public static boolean canEntityWalkOnPowderSnow(Entity entity) {
        return entity.getType().is(EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS)
            || entity instanceof LivingEntity living
                && living.getItemBySlot(EquipmentSlot.FEET).is(Items.LEATHER_BOOTS);
    }
}
