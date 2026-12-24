/* What the recipe book asks of a player's `Inventory`, whose slots are the engine's. See `HostCodec`. */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.List;
import net.minecraft.core.component.DataComponents;
import net.minecraft.world.entity.player.StackedContents;
import net.minecraft.world.item.ItemStack;

public final class Inventory {
    private static final int MAIN = 36;
    private static final int OFF_HAND = 40;

    private Inventory() {}

    /** `Inventory.items`. shortcut: a list of the slots' stacks, which does not change them. */
    public static Object items(Object inventory) {
        List<Object> items = new ArrayList<>();
        for (int i = 0; i < MAIN; i++) {
            items.add(((net.minecraft.world.entity.player.Inventory) inventory).getItem(i));
        }
        return items;
    }

    public static void fillStackedContents(net.minecraft.world.entity.player.Inventory inventory, StackedContents contents) {
        for (int i = 0; i < MAIN; i++) {
            contents.accountSimpleStack(inventory.getItem(i));
        }
    }

    public static int findSlotMatchingUnusedItem(net.minecraft.world.entity.player.Inventory inventory, ItemStack wanted) {
        for (int i = 0; i < MAIN; i++) {
            ItemStack stack = inventory.getItem(i);
            if (!stack.isEmpty()
                && ItemStack.isSameItemSameComponents(wanted, stack)
                && !stack.isDamaged()
                && !stack.isEnchanted()
                && !stack.has(DataComponents.CUSTOM_NAME)) {
                return i;
            }
        }
        return -1;
    }

    private static boolean hasRoom(ItemStack stack, ItemStack added) {
        return !stack.isEmpty()
            && ItemStack.isSameItemSameComponents(stack, added)
            && stack.isStackable()
            && stack.getCount() < stack.getMaxStackSize();
    }

    // shortcut: not the held slot first; ask the host for it when a mod puts the stack there itself.
    public static int getSlotWithRemainingSpace(net.minecraft.world.entity.player.Inventory inventory, ItemStack added) {
        if (hasRoom(inventory.getItem(OFF_HAND), added)) {
            return OFF_HAND;
        }
        for (int i = 0; i < MAIN; i++) {
            if (hasRoom(inventory.getItem(i), added)) {
                return i;
            }
        }
        return -1;
    }
}
