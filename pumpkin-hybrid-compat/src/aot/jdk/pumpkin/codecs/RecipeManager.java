/*
 * A version's `RecipeManager` for a mod: the mods' own recipes, which the host loads from their
 * data (`put`) and their code asks for by type. Vanilla's types are the engine's. See `HostCodec`.
 */
package pumpkin.codecs;

import com.google.gson.JsonParser;
import com.llamalad7.mixinextras.injector.wrapoperation.Operation;
import com.mojang.serialization.JsonOps;
import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.RecipeHolder;
import net.minecraft.world.item.crafting.RecipeInput;
import net.minecraft.world.item.crafting.RecipeType;
import net.minecraft.world.level.Level;

@SuppressWarnings({"unchecked", "rawtypes"})
public final class RecipeManager {
    private static final List<RecipeHolder> RECIPES = new ArrayList<>();

    private RecipeManager() {}

    /** Reads a recipe with its serializer's codec and keeps it. */
    public static void put(net.minecraft.resources.ResourceLocation id, String json) {
        Recipe recipe = (Recipe) Recipe.CODEC.parse(JsonOps.INSTANCE, JsonParser.parseString(json)).getOrThrow();
        RECIPES.add(new RecipeHolder(id, recipe));
    }

    static RecipeHolder at(int index) {
        return RECIPES.get(index);
    }

    public static Optional getRecipeFor(
        net.minecraft.world.item.crafting.RecipeManager manager, RecipeType type, RecipeInput input, Level level) {
        return find(type, input, level);
    }

    private static Optional find(RecipeType type, RecipeInput input, Level level) {
        if (input.isEmpty()) {
            return Optional.empty();
        }
        for (RecipeHolder holder : RECIPES) {
            Recipe recipe = holder.value();
            if (recipe.getType() == type && recipe.matches(input, level)) {
                return Optional.of(holder);
            }
        }
        return Optional.empty();
    }

    public static List getAllRecipesFor(net.minecraft.world.item.crafting.RecipeManager manager, RecipeType type) {
        List<Object> found = new ArrayList<>();
        for (RecipeHolder holder : RECIPES) {
            if (holder.value().getType() == type) {
                found.add(holder);
            }
        }
        return found;
    }

    // shortcut: only the mods' own recipes; add vanilla's when a mod asks for one by its name.
    public static Optional byKey(
        net.minecraft.world.item.crafting.RecipeManager manager, net.minecraft.resources.ResourceLocation id) {
        for (RecipeHolder holder : RECIPES) {
            if (holder.id().equals(id)) {
                return Optional.of(holder);
            }
        }
        return Optional.empty();
    }

    public static net.minecraft.world.item.crafting.RecipeManager.CachedCheck createCheck(RecipeType type) {
        return (input, level) -> find(type, input, level);
    }

    /** A recipe's id and what its serializer writes for the client, by its place. */
    public static Object[] sync(int index, RegistryAccess registries) {
        RecipeHolder holder = RECIPES.get(index);
        Recipe recipe = holder.value();
        return new Object[] {
            holder.id().toString(), Payloads.encode((StreamCodec) recipe.getSerializer().streamCodec(), recipe, registries)
        };
    }

    /**
     * What a mod's mixins of the brewing stand take: its five slots, and the call they wrap, which
     * only notes (in the third) that the mod left it to the server.
     */
    public static Object[] brewing(ItemStack first, ItemStack second, ItemStack third, ItemStack ingredient, ItemStack fuel) {
        boolean[] left = new boolean[1];
        Operation<Object> server = arguments -> {
            left[0] = true;
            return Boolean.FALSE;
        };
        return new Object[] {
            NonNullList.of(ItemStack.EMPTY, new Object[] {first, second, third, ingredient, fuel}), server, left
        };
    }

    /** The slots the mod brewed, or null when it left them to the server. */
    public static Object[] brewed(Object[] brewing) {
        return ((boolean[]) brewing[2])[0] ? null : ((List<Object>) brewing[0]).toArray();
    }
}
