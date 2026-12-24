/* `Ingredient.getStackingIds`, whose list is the module's. See `HostCodec`. */
package pumpkin.codecs;

import it.unimi.dsi.fastutil.ints.IntArrayList;
import it.unimi.dsi.fastutil.ints.IntList;
import net.minecraft.world.entity.player.StackedContents;
import net.minecraft.world.item.ItemStack;

public final class Ingredient {
    private Ingredient() {}

    public static IntList getStackingIds(net.minecraft.world.item.crafting.Ingredient ingredient) {
        IntArrayList ids = new IntArrayList();
        for (ItemStack stack : ingredient.getItems()) {
            ids.add(StackedContents.getStackingIndex(stack));
        }
        return ids;
    }
}
