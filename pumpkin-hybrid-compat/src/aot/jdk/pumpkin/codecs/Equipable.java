/* `Equipable.get`. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.world.item.ItemStack;

public final class Equipable {
    private Equipable() {}

    // shortcut: no item says what slot it is worn in, so a creature holds what it is given and
    // makes no sound; ask the host for the item's when a mod's creature must wear armour.
    public static net.minecraft.world.item.Equipable get(ItemStack stack) {
        return null;
    }
}
