/*
 * A version's `LootTable` for a mod: the engine rolls it, and the module, whose containers and
 * consumers take the items, puts them where they go. See `HostCodec`.
 */
package pumpkin.codecs;

import it.unimi.dsi.fastutil.objects.ObjectArrayList;
import java.util.List;
import java.util.function.Consumer;
import net.minecraft.world.Container;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.storage.loot.LootParams;
import pumpkin.library.HostLevel;

@SuppressWarnings({"unchecked", "rawtypes"})
public final class LootTable {
    private LootTable() {}

    public static ObjectArrayList<ItemStack> getRandomItems(
        net.minecraft.world.level.storage.loot.LootTable table, LootParams params) {
        ObjectArrayList<ItemStack> items = new ObjectArrayList<>();
        items.addAll(HostLevel.loot(table, params, null, java.util.concurrent.ThreadLocalRandom.current().nextLong()));
        return items;
    }

    public static void getRandomItems(
        net.minecraft.world.level.storage.loot.LootTable table, LootParams params, long seed, Consumer out) {
        for (ItemStack stack : HostLevel.loot(table, params, null, seed)) {
            out.accept(stack);
        }
    }

    public static void fill(
        net.minecraft.world.level.storage.loot.LootTable table, Container container, LootParams params, long seed) {
        byte[] taken = new byte[container.getContainerSize()];
        for (int slot = 0; slot < taken.length; slot++) {
            taken[slot] = (byte) (container.getItem(slot).isEmpty() ? 0 : 1);
        }
        List<ItemStack> placed = HostLevel.loot(table, params, taken, seed);
        for (int slot = 0; slot < placed.size(); slot++) {
            if (!placed.get(slot).isEmpty()) {
                container.setItem(slot, placed.get(slot));
            }
        }
    }
}
