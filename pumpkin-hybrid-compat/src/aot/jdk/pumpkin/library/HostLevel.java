/*
 * What the host answers about a level under `pumpkin.codecs.Level`, whose methods follow
 * vanilla's over it. No class file of it is compiled: its calls are the server's. Kept here as
 * the contract.
 */
package pumpkin.library;

import java.util.List;
import net.minecraft.core.BlockPos;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.LevelReader;

public final class HostLevel {
    private HostLevel() {}

    /** `PlacementUtils.inlinePlaced`, with what the feature's configuration holds. */
    public static native net.minecraft.core.Holder<net.minecraft.world.level.levelgen.placement.PlacedFeature> placedFeature(
        Object feature, Object placed, Object[] modifiers);

    /** `SinglePoolElement.single(template, processors).apply(projection)`. */
    public static native net.minecraft.world.level.levelgen.structure.pools.SinglePoolElement building(
        String template, Object processors, Object projection);

    /** Every entity and player whose box meets this one, without `except`. */
    public static native List<Entity> entities(
        LevelReader level, Entity except, double x1, double y1, double z1, double x2, double y2, double z2);

    public static native List<Player> players(LevelReader level);

    /** The blocks' collision boxes that meet this one: block x, y, z and six corners each. */
    public static native double[] collisions(
        BlockGetter level, Entity entity, double x1, double y1, double z1, double x2, double y2, double z2);

    /** Whether a block that suffocates (0), any liquid (1) or an unloaded chunk (2) is in the box. */
    public static native boolean any(
        LevelReader level, int what, double x1, double y1, double z1, double x2, double y2, double z2);

    /** Whether the world border stops the entity at this box. */
    public static native boolean border(
        LevelReader level, Entity entity, double x1, double y1, double z1, double x2, double y2, double z2);

    /** The world's difficulty, by its id. */
    public static native int difficulty(LevelReader level);

    /** Particles for who is near: position, offset and speed; how many players see them. */
    public static native int particles(LevelReader level, Object particle, int count, double[] where);

    /** A sound event, or a holder of one, for the level's players but `except`: x, y, z, volume, pitch. */
    public static native void sound(LevelReader level, Player except, Object sound, Object source, double[] how);

    /** Vanilla's numbered effect at a block, for the level's players but `except`. */
    public static native void event(LevelReader level, Player except, int type, BlockPos at, int data);

    /** Sends a packet's bytes to who tracks the entity, and to itself when it is a player. */
    public static native void broadcast(int entity, boolean self, String packet, byte[] bytes);

    /** What a slot of the player's open menu holds now, or its cursor for -1. */
    public static native void menuSlot(int player, int slot, net.minecraft.world.item.ItemStack stack);

    /** A number of the player's open menu, as how long its fire burns. */
    public static native void menuData(int player, int index, int value);

    /** A registry's tag, or null when nothing has it. */
    public static native Object tag(net.minecraft.core.Registry<?> registry, net.minecraft.tags.TagKey<?> tag);

    /** The structures that reach into a chunk: each is its own holder and start. */
    public static native List<Object> structures(Object level, int x, int z);

    /** The types of points of interest, as holders: vanilla's, then the mods'. */
    public static native List<net.minecraft.core.Holder<net.minecraft.world.entity.ai.village.poi.PoiType>> poiTypes();

    /** Where a type's blocks are in the loaded chunks, within a radius; `states` are a mod type's, null for vanilla's. */
    public static native List<BlockPos> pois(Object level, Object type, Object[] states, BlockPos center, int radius);

    /** A mod's entity by its type's key, or null. */
    public static native Entity create(Object level, String type);

    /** One more occupant of a hive, by the tags it is kept as. */
    public static native void storeBee(Object hive, net.minecraft.nbt.CompoundTag entity, int ticks, int least);

    /** What a table gives with its `LootParams`; with the slots already taken, one stack for each slot, empty where it puts none. */
    public static native List<net.minecraft.world.item.ItemStack> loot(
        Object table, Object params, byte[] taken, long seed);
}
