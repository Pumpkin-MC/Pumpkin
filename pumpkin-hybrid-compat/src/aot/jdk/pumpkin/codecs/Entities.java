/*
 * What the host calls to make and run a mod's entities, whose classes compile with Minecraft's
 * own (`remap::official`), and the values the host hands them.
 */
package pumpkin.codecs;

import com.google.common.collect.ImmutableList;
import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import com.mojang.serialization.MapCodec;
import java.util.ArrayList;
import java.util.UUID;
import java.util.function.BiConsumer;
import net.minecraft.advancements.critereon.EntitySubPredicate;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderLookup;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.level.ServerEntity;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.InteractionResultHolder;
import net.minecraft.world.ItemInteractionResult;
import net.minecraft.world.damagesource.DamageEffects;
import net.minecraft.world.damagesource.DamageScaling;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.damagesource.DamageSources;
import net.minecraft.world.damagesource.DamageType;
import net.minecraft.world.effect.MobEffect;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Pose;
import net.minecraft.world.entity.ai.Brain;
import net.minecraft.world.entity.ai.attributes.AttributeSupplier;
import net.minecraft.world.entity.ai.memory.MemoryModuleType;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.entity.vehicle.Boat;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.component.CustomData;
import net.minecraft.world.item.context.BlockPlaceContext;
import net.minecraft.world.item.context.UseOnContext;
import net.minecraft.world.level.ClipContext;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.entity.BeehiveBlockEntity;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.entity.BlockEntityTicker;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;
import pumpkin.library.HostEntities;

public final class Entities {
    private Entities() {}

    /** A brain that remembers nothing. */
    public static Object brain() {
        return new Brain<>(java.util.List.of(), java.util.List.of(), com.google.common.collect.ImmutableList.of(), () -> null);
    }

    public static Object slot(int ordinal) {
        return EquipmentSlot.values()[ordinal];
    }

    /** `Direction` (0), its `Axis` (1), `Plane` (2) or `AxisDirection` (3), `Pose` (4) or
     *  `HumanoidArm` (5) of that ordinal. */
    public static Object direction(int kind, int ordinal) {
        return switch (kind) {
            case 0 -> Direction.values()[ordinal];
            case 1 -> Direction.Axis.values()[ordinal];
            case 2 -> Direction.Plane.values()[ordinal];
            case 3 -> Direction.AxisDirection.values()[ordinal];
            case 4 -> net.minecraft.world.entity.Pose.values()[ordinal];
            default -> net.minecraft.world.entity.HumanoidArm.values()[ordinal];
        };
    }

    /** The type of some damage and its entities, direct and to blame. */
    public static Object[] damage(Object source) {
        DamageSource of = (DamageSource) source;
        return new Object[] {of.typeHolder(), of.getDirectEntity(), of.getEntity()};
    }

    public static Object dimensions(float width, float height, float eyes, int fixed) {
        EntityDimensions made = fixed != 0 ? EntityDimensions.fixed(width, height) : EntityDimensions.scalable(width, height);
        return eyes > 0 ? made.withEyeHeight(eyes) : made;
    }

    /** `shape` (none when null) with one more box. */
    public static Object box(double x1, double y1, double z1, double x2, double y2, double z2, Object shape) {
        VoxelShape made = Shapes.create(x1, y1, z1, x2, y2, z2);
        return shape == null ? made : Shapes.or((VoxelShape) shape, made);
    }

    public static Object noShape() {
        return Shapes.empty();
    }

    /** Where a mod's item is worn, null when it does not say. */
    public static Object wornIn(Object stack) {
        return ((net.minecraft.world.item.ItemStack) stack).getItem() instanceof net.minecraft.world.item.Equipable worn ? worn.getEquipmentSlot() : null;
    }

    /** The shape's boxes, six corners each. */
    public static double[] boxes(Object shape) {
        java.util.List<AABB> boxes = ((VoxelShape) shape).toAabbs();
        double[] corners = new double[boxes.size() * 6];
        int at = 0;
        for (AABB box : boxes) {
            corners[at++] = box.minX;
            corners[at++] = box.minY;
            corners[at++] = box.minZ;
            corners[at++] = box.maxX;
            corners[at++] = box.maxY;
            corners[at++] = box.maxZ;
        }
        return corners;
    }

    /** What `FabricDefaultAttributeRegistry.register` takes, as the supplier the entities read. */
    public static Object supplier(Object attributes) {
        return attributes instanceof AttributeSupplier.Builder builder ? builder.build() : attributes;
    }

    public static Object damageSources(net.minecraft.core.RegistryAccess registries) {
        return new DamageSources(registries);
    }

    public static Object damageType(String message, String scaling, float exhaustion, String effects) {
        return new DamageType(message, DamageScaling.valueOf(scaling), exhaustion, DamageEffects.valueOf(effects));
    }

    /** One tick, as `ServerLevel.tickNonPassenger`, with those that ride the entity. */
    public static void tick(Object ticked) {
        Entity entity = (Entity) ticked;
        entity.setOldPosAndRot();
        ++entity.tickCount;
        entity.tick();
        for (Entity passenger : entity.getPassengers()) {
            tickPassenger(entity, passenger);
        }
    }

    private static void tickPassenger(Entity vehicle, Entity passenger) {
        if (HostEntities.hosted(passenger)) {
            return;
        }
        if (passenger.isRemoved() || passenger.getVehicle() != vehicle) {
            passenger.stopRiding();
            return;
        }
        passenger.setOldPosAndRot();
        ++passenger.tickCount;
        passenger.rideTick();
        for (Entity next : passenger.getPassengers()) {
            tickPassenger(passenger, next);
        }
    }

    /** Position, movement, rotations, head and body rotation, on ground, removed, id and size. */
    public static double[] state(Object read) {
        Entity entity = (Entity) read;
        float body = entity instanceof LivingEntity living ? living.yBodyRot : entity.getYRot();
        return new double[] {
            entity.getX(), entity.getY(), entity.getZ(),
            entity.getDeltaMovement().x, entity.getDeltaMovement().y, entity.getDeltaMovement().z,
            entity.getYRot(), entity.getXRot(), entity.getYHeadRot(), body,
            entity.onGround() ? 1 : 0,
            entity.isRemoved() ? 1 + entity.getRemovalReason().ordinal() : 0,
            entity.getId(),
            entity.getBbWidth(), entity.getBbHeight(), entity.getEyeHeight(),
        };
    }

    /** What sends an entity's changes: vanilla's `ServerEntity` and the packets it made. */
    static final class Tracker {
        final ServerEntity entity;
        final Entity of;
        final ArrayList<Object> packets = new ArrayList<>();

        Tracker(ServerLevel level, Entity of, int interval, boolean movement) {
            this.of = of;
            entity = new ServerEntity(level, of, interval, movement, packets::add);
        }

        Object[] take() {
            Object[] taken = packets.toArray();
            packets.clear();
            return taken;
        }
    }

    public static Object tracker(ServerLevel level, Object of, int interval, int movement) {
        return new Tracker(level, (Entity) of, interval, movement != 0);
    }

    /** The packets of this tick's changes. */
    public static Object[] changes(Object tracker) {
        Tracker from = (Tracker) tracker;
        from.entity.sendChanges();
        return from.take();
    }

    /** The packets that show the entity to a player. */
    public static Object[] pair(Object tracker, ServerPlayer player) {
        Tracker from = (Tracker) tracker;
        ArrayList<Object> packets = new ArrayList<>();
        from.entity.sendPairingData(player, packets::add);
        from.of.startSeenByPlayer(player);
        return packets.toArray();
    }

    public static void unpair(Object tracker, ServerPlayer player) {
        ((Tracker) tracker).of.stopSeenByPlayer(player);
    }

    /** The payload of a mod's packet, or null for one of Minecraft's. */
    public static Object payload(Object packet) {
        return packet instanceof ClientboundCustomPayloadPacket custom ? custom.payload() : null;
    }

    /** The entity as the server knows it, before it joins the level. */
    public static void identify(Object made, int id, String uuid) {
        Entity entity = (Entity) made;
        entity.setId(id);
        if (uuid != null) {
            entity.setUUID(UUID.fromString(uuid));
        }
    }

    public static void place(Object placed, double x, double y, double z, float yaw, float pitch) {
        ((Entity) placed).moveTo(x, y, z, yaw, pitch);
    }

    /** `Item.getPlayerPOVHitResult`. */
    public static Object seen(Player player, Object fluid) {
        Vec3 from = player.getEyePosition();
        Vec3 to = from.add(player.calculateViewVector(player.getXRot(), player.getYRot()).scale(player.blockInteractionRange()));
        return pumpkin.codecs.Level.clip(player.level(), new ClipContext(from, to, ClipContext.Block.OUTLINE, (ClipContext.Fluid) fluid, player));
    }

    /** Seats a rider where the vehicle has it. */
    public static void seat(Object vehicle, Object passenger) {
        ((Entity) vehicle).positionRider((Entity) passenger);
    }

    /** Who drives the vehicle, or null. */
    public static Object driver(Object vehicle) {
        return ((Entity) vehicle).getControllingPassenger();
    }

    /** Where a rider that leaves the vehicle stands. */
    public static double[] dismount(Object vehicle, Object passenger) {
        Vec3 at = ((Entity) vehicle).getDismountLocationForPassenger((LivingEntity) passenger);
        return new double[] {at.x, at.y, at.z};
    }

    public static void paddle(Object vehicle, boolean left, boolean right) {
        if (vehicle instanceof Boat boat) {
            boat.setPaddleState(left, right);
        }
    }

    /** `LivingEntity.getDismountPoses`, and `Player`'s. */
    public static Object dismountPoses(boolean player) {
        return player ? ImmutableList.of(Pose.STANDING, Pose.CROUCHING, Pose.SWIMMING) : ImmutableList.of(Pose.STANDING);
    }

    public static void push(Object pushed, double x, double y, double z) {
        ((Entity) pushed).setDeltaMovement(x, y, z);
        ((Entity) pushed).hasImpulse = true;
    }

    /** Why it could not, or null. */
    public static String save(Object saved, CompoundTag into) {
        try {
            ((Entity) saved).saveWithoutId(into);
            return null;
        } catch (RuntimeException failed) {
            return String.valueOf(failed.getMessage());
        }
    }

    public static void load(Object loaded, CompoundTag from) {
        ((Entity) loaded).load(from);
    }

    /** Lets a mod's entity out of a hive, as `BeehiveBlockEntity.releaseOccupant`; whether it is in the world. */
    public static boolean leaveHive(Level level, BlockPos hive, CompoundTag kept, int ticks, Player angryAt) {
        Entity out = new BeehiveBlockEntity.Occupant(CustomData.of(kept), ticks, 0).createEntity(level, hive);
        if (out == null) {
            return false;
        }
        if (angryAt != null && out instanceof LivingEntity living) {
            living.getBrain().setMemory(MemoryModuleType.ATTACK_TARGET, angryAt);
        }
        return level.addFreshEntity(out);
    }

    /** Who takes the drops of a block an explosion hits: they fall where it says. */
    public static Object drops(Level level) {
        BiConsumer<net.minecraft.world.item.ItemStack, BlockPos> taker = (stack, at) -> Block.popResource(level, at, stack);
        return taker;
    }

    /** A loot predicate of a mod's own type (`EntitySubPredicate`), given as its JSON. */
    public static boolean matches(String type, String json, Entity entity, ServerLevel level, Vec3 at) {
        MapCodec<? extends EntitySubPredicate> codec =
            BuiltInRegistries.ENTITY_SUB_PREDICATE_TYPE.get(ResourceLocation.parse(type));
        return codec != null
            && codec.codec().parse(JsonOps.INSTANCE, JsonParser.parseString(json)).getOrThrow().matches(entity, level, at);
    }

    public static void remove(Object removed, int reason) {
        ((Entity) removed).remove(Entity.RemovalReason.values()[reason]);
    }

    /** The server no longer has the entity: as vanilla's chunk unloading, unless it was removed.
     * Its memories go too, as those of the entities near it would keep each other in use. */
    public static void unloaded(Object unloaded) {
        if (!((Entity) unloaded).isRemoved()) {
            ((Entity) unloaded).setRemoved(Entity.RemovalReason.UNLOADED_TO_CHUNK);
        }
        if (unloaded instanceof LivingEntity living) {
            living.getBrain().clearMemories();
        }
    }

    /** A player's hand on the entity; whether that did something. */
    public static boolean interact(Object used, Player player, int hand, double x, double y, double z) {
        Entity entity = (Entity) used;
        InteractionHand with = hand == 0 ? InteractionHand.MAIN_HAND : InteractionHand.OFF_HAND;
        return entity.interactAt(player, new Vec3(x, y, z), with).consumesAction()
            || entity.interact(player, with).consumesAction();
    }

    /** The stack an item's `use` leaves in the hand. */
    public static ItemStack left(Object result) {
        return (ItemStack) ((InteractionResultHolder<?>) result).getObject();
    }

    /** What a use came to: 0 for nothing, 1 for something, 2 when a block's own use comes next. */
    public static int outcome(Object result) {
        if (result instanceof ItemInteractionResult with) {
            return with == ItemInteractionResult.PASS_TO_DEFAULT_BLOCK_INTERACTION ? 2 : with.consumesAction() ? 1 : 0;
        }
        return ((InteractionResult) result).consumesAction() ? 1 : 0;
    }

    /** Where a player's hand meets a block, `side` being the direction's number. */
    public static Object hit(double x, double y, double z, int side, BlockPos pos) {
        return new BlockHitResult(new Vec3(x, y, z), Direction.from3DDataValue(side), pos, false);
    }

    /** What a block's own use answers when it does nothing, with an item in the hand or without. */
    public static Object pass(boolean item) {
        return item ? ItemInteractionResult.PASS_TO_DEFAULT_BLOCK_INTERACTION : InteractionResult.PASS;
    }

    /** How a player places a block where they aim. */
    public static Object placement(Player player, InteractionHand hand, ItemStack stack, Object hit) {
        return new BlockPlaceContext(player, hand, stack, (BlockHitResult) hit);
    }

    /** How a player uses an item on a block where they aim. */
    public static UseOnContext useOn(Player player, InteractionHand hand, Object hit) {
        return new UseOnContext(player, hand, (BlockHitResult) hit);
    }

    /** A block entity in its level, whose block has that state (null when it is not its block). */
    public static void blockEntered(Object entered, Level level, BlockState state) {
        BlockEntity entity = (BlockEntity) entered;
        if (entity.getLevel() == null) {
            entity.setLevel(level);
        }
        if (state != null && entity.getBlockState() != state) {
            entity.setBlockState(state);
        }
    }

    public static void blockRemoved(Object removed) {
        ((BlockEntity) removed).setRemoved();
    }

    public static void blockRead(Object read, CompoundTag from, HolderLookup.Provider registries) {
        ((BlockEntity) read).loadCustomOnly(from, registries);
    }

    public static CompoundTag blockSaved(Object saved, HolderLookup.Provider registries) {
        return ((BlockEntity) saved).saveCustomOnly(registries);
    }

    /** What the clients know of it. */
    public static CompoundTag blockUpdate(Object told, HolderLookup.Provider registries) {
        return ((BlockEntity) told).getUpdateTag(registries);
    }

    @SuppressWarnings("unchecked")
    public static void blockTick(Object ticker, Level level, BlockPos pos, BlockState state, Object ticked) {
        ((BlockEntityTicker<BlockEntity>) ticker).tick(level, pos, state, (BlockEntity) ticked);
    }

    /** Damage of that type by those entities (null for none). */
    public static boolean hurt(Object hurt, Holder<DamageType> type, Object direct, Object by, float amount) {
        return ((Entity) hurt).hurt(new DamageSource(type, (Entity) direct, (Entity) by), amount);
    }

    public static String uuid(Object entity) {
        return ((Entity) entity).getStringUUID();
    }

    public static Object type(Object entity) {
        return ((Entity) entity).getType();
    }

    /** What a mod's argument type reads in `text` from `cursor[0]`, where it leaves its end. */
    public static Object parse(Object type, String text, int[] cursor)
        throws com.mojang.brigadier.exceptions.CommandSyntaxException {
        com.mojang.brigadier.StringReader reader = new com.mojang.brigadier.StringReader(text);
        reader.setCursor(cursor[0]);
        Object value = ((com.mojang.brigadier.arguments.ArgumentType<?>) type).parse(reader);
        cursor[0] = reader.getCursor();
        return value;
    }

    /** The text a reader has left once it moves `read` further. */
    public static String rest(Object reader, int read) {
        com.mojang.brigadier.StringReader text = (com.mojang.brigadier.StringReader) reader;
        text.setCursor(text.getCursor() + read);
        return text.getRemaining();
    }

    /** What a codec reads in JSON. */
    public static Object decode(Object codec, String json) {
        return ((com.mojang.serialization.Codec<?>) codec)
            .parse(com.mojang.serialization.JsonOps.INSTANCE, com.google.gson.JsonParser.parseString(json)).getOrThrow();
    }

    /** What `Feature.place` is given for a feature of a mod, with the configuration its codec read. */
    public static Object featureContext(
        net.minecraft.world.level.WorldGenLevel level, net.minecraft.world.level.chunk.ChunkGenerator generator,
        net.minecraft.util.RandomSource random, BlockPos origin, Object config) {
        return new net.minecraft.world.level.levelgen.feature.FeaturePlaceContext<>(
            java.util.Optional.empty(), level, generator, random, origin,
            (net.minecraft.world.level.levelgen.feature.configurations.FeatureConfiguration) config);
    }

    /** What a mod's behaviour leaves of the stack a dispenser gives it. */
    public static Object dispensed(Object behaviour, Object source, net.minecraft.world.item.ItemStack stack) {
        return ((net.minecraft.core.dispenser.DispenseItemBehavior) behaviour)
            .dispense((net.minecraft.core.dispenser.BlockSource) source, stack);
    }

    /** The map of a list of keys, each followed by its value. */
    public static java.util.Map pairs(java.util.List words) {
        java.util.Map<Object, Object> map = new java.util.LinkedHashMap<>();
        for (int at = 0; at < words.size(); at += 2) map.put(words.get(at), words.get(at + 1));
        return map;
    }

    /** Runs the classes whose statics are vanilla's entries of the entities' registries. */
    public static void registries() {
        Object[] first = {
            net.minecraft.world.entity.ai.memory.MemoryModuleType.DUMMY,
            net.minecraft.world.entity.ai.sensing.SensorType.DUMMY,
            net.minecraft.world.entity.schedule.Activity.CORE,
            net.minecraft.world.entity.schedule.Schedule.EMPTY,
            net.minecraft.world.entity.ai.attributes.Attributes.MAX_HEALTH,
            net.minecraft.world.effect.MobEffects.LUCK,
        };
    }

    /** An effect's category, whether it acts at once and its colour, in one number. */
    public static long effectTraits(Object effect) {
        MobEffect known = (MobEffect) effect;
        return (long) known.getColor() << 8 | (known.isInstantenous() ? 4 : 0) | known.getCategory().ordinal();
    }

    /** One tick of an effect the engine keeps: whether it goes on. */
    public static boolean tickEffect(Object effect, Object carrier, int duration, int amplifier) {
        MobEffect known = (MobEffect) effect;
        return !known.shouldApplyEffectTickThisTick(duration, amplifier)
            || known.applyEffectTick((LivingEntity) carrier, amplifier);
    }

    /** An effect the engine keeps, as the mods see it. */
    @SuppressWarnings("unchecked")
    public static Object effectInstance(Object holder, int duration, int amplifier, int flags) {
        return new MobEffectInstance(
            (net.minecraft.core.Holder<MobEffect>) holder, duration, amplifier, (flags & 1) != 0, (flags & 2) != 0, (flags & 4) != 0);
    }

    /** An instance's duration, amplifier and flags, in one number. */
    public static long effectNumbers(Object instance) {
        MobEffectInstance given = (MobEffectInstance) instance;
        long flags = (given.isAmbient() ? 1 : 0) | (given.isVisible() ? 2 : 0) | (given.showIcon() ? 4 : 0);
        return flags << 40 | (long) (given.getAmplifier() & 255) << 32 | given.getDuration() & 0xffffffffL;
    }

    public static Object effectOf(Object instance) {
        return ((MobEffectInstance) instance).getEffect();
    }

    /** Whether an instance of a mod's own class is over, as Minecraft's tick asks it. */
    public static boolean effectEnded(Object instance) {
        MobEffectInstance given = (MobEffectInstance) instance;
        return !given.isInfiniteDuration() && given.getDuration() <= 0;
    }
}
