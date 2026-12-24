/*
 * The menus a mod opens, which run with Minecraft's own code (`remap::official`). The host opens
 * one, hands it the player's clicks and hears what changed through `HostLevel.menuSlot` and
 * `menuData`; its screen for the engine shows that (`server_mixins::menus`).
 */
package pumpkin.codecs;

import java.util.HashMap;
import java.util.List;
import java.util.Map;
import net.minecraft.core.NonNullList;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.MenuProvider;
import net.minecraft.world.SimpleContainer;
import net.minecraft.world.entity.SlotAccess;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.inventory.ClickAction;
import net.minecraft.world.inventory.ClickType;
import net.minecraft.world.inventory.ContainerSynchronizer;
import net.minecraft.world.inventory.RecipeBookMenu;
import net.minecraft.world.inventory.Slot;
import net.minecraft.world.item.ItemStack;
import pumpkin.library.HostLevel;

public final class Menus {
    /** By the player's entity id. */
    private static final Map<Integer, MenuProvider> ASKED = new HashMap<>();
    private static final Map<Integer, AbstractContainerMenu> OPEN = new HashMap<>();

    private Menus() {}

    /** Keeps what `Player.openMenu` was given until the host opens it, out of the mod's call. */
    public static void ask(int player, Object provider) {
        ASKED.put(player, (MenuProvider) provider);
    }

    /** The menu's type and its title, or null when the provider gives no menu. */
    public static Object[] open(int player, int id, Player by) {
        MenuProvider provider = ASKED.remove(player);
        if (provider == null) {
            return null;
        }
        AbstractContainerMenu menu = provider.createMenu(id, by.getInventory(), by);
        if (menu == null) {
            return null;
        }
        OPEN.put(player, menu);
        menu.setSynchronizer(new Told(player));
        return new Object[] {menu.getType(), provider.getDisplayName()};
    }

    /** The player's open menu, or null. */
    public static Object current(int player) {
        return OPEN.get(player);
    }

    public static boolean valid(int player, Player by) {
        AbstractContainerMenu menu = OPEN.get(player);
        return menu != null && menu.stillValid(by);
    }

    public static void click(int player, Player by, int slot, int button, int type) {
        AbstractContainerMenu menu = OPEN.get(player);
        if (menu != null) {
            menu.clicked(slot, button, ClickType.values()[type], by);
            menu.broadcastChanges();
        }
    }

    public static boolean button(int player, Player by, int button) {
        AbstractContainerMenu menu = OPEN.get(player);
        boolean done = menu != null && menu.clickMenuButton(by, button);
        if (done) {
            menu.broadcastChanges();
        }
        return done;
    }

    /** A click on a recipe of the book, by its place in `RecipeManager`. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    public static void place(int player, Player by, int recipe, int all) {
        if (OPEN.get(player) instanceof RecipeBookMenu menu && menu.stillValid(by)) {
            menu.handlePlacement(all != 0, RecipeManager.at(recipe), (ServerPlayer) by);
            menu.broadcastChanges();
        }
    }

    public static void tick(int player) {
        AbstractContainerMenu menu = OPEN.get(player);
        if (menu != null) {
            menu.broadcastChanges();
        }
    }

    public static void close(int player, Player by) {
        AbstractContainerMenu menu = OPEN.remove(player);
        if (menu != null) {
            menu.removed(by);
        }
    }

    /**
     * What an item is told of a click on it in a slot of the engine's: the slot, the click and the
     * cursor, whose stack the last one keeps.
     */
    public static Object[] clickedOn(ItemStack held, ItemStack carried, boolean secondary, boolean allowed) {
        SimpleContainer cursor = new SimpleContainer(1);
        cursor.setItem(0, carried);
        Slot slot = new Slot(new SimpleContainer(held), 0, 0, 0) {
            @Override
            public boolean allowModification(Player player) {
                return allowed;
            }
        };
        ClickAction action = secondary ? ClickAction.SECONDARY : ClickAction.PRIMARY;
        return new Object[] {slot, action, SlotAccess.forContainer(cursor, 0), cursor};
    }

    /** The stack `clickedOn`'s cursor was left with. */
    public static Object cursor(Object cursor) {
        return ((SimpleContainer) cursor).getItem(0);
    }

    private static final class Told implements ContainerSynchronizer {
        private final int player;

        Told(int player) {
            this.player = player;
        }

        @Override
        public void sendInitialData(AbstractContainerMenu menu, NonNullList<ItemStack> items, ItemStack carried, int[] data) {
            // As the module's own list, which `NonNullList`'s calls are not in a companion.
            List<ItemStack> shown = items;
            for (int i = 0; i < shown.size(); i++) {
                HostLevel.menuSlot(player, i, shown.get(i));
            }
            HostLevel.menuSlot(player, -1, carried);
            for (int i = 0; i < data.length; i++) {
                HostLevel.menuData(player, i, data[i]);
            }
        }

        @Override
        public void sendSlotChange(AbstractContainerMenu menu, int slot, ItemStack stack) {
            HostLevel.menuSlot(player, slot, stack);
        }

        @Override
        public void sendCarriedChange(AbstractContainerMenu menu, ItemStack stack) {
            HostLevel.menuSlot(player, -1, stack);
        }

        @Override
        public void sendDataChange(AbstractContainerMenu menu, int index, int value) {
            HostLevel.menuData(player, index, value);
        }
    }
}
