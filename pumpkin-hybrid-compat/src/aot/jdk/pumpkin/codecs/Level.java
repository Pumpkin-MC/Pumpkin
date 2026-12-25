/*
 * A level's queries that vanilla builds from others, over `HostLevel`: `ServerLevel`,
 * `LevelReader` and the other interfaces of a level all come here. See `HostCodec`.
 */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.UUID;
import java.util.function.Predicate;
import java.util.function.Supplier;
import java.util.stream.Stream;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.sounds.SoundSource;
import net.minecraft.util.Mth;
import net.minecraft.util.profiling.ProfilerFiller;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.damagesource.DamageSources;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntitySelector;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.ai.targeting.TargetingConditions;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.ClipContext;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.BooleanOp;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;
import pumpkin.library.HostLevel;

public final class Level {
    private Level() {}

    /** `SignalGetter.getDirectSignalTo`. */
    public static int getDirectSignalTo(net.minecraft.world.level.Level level, BlockPos at) {
        int strongest = 0;
        for (Direction side : Direction.values()) {
            BlockPos from = at.relative(side);
            strongest = Math.max(strongest, level.getBlockState(from).getDirectSignal(level, from, side));
        }
        return strongest;
    }

    private static DamageSources damageSources;

    public static DamageSources damageSources(net.minecraft.world.level.Level level) {
        if (damageSources == null) {
            damageSources = new DamageSources(level.registryAccess());
        }
        return damageSources;
    }

    public static ProfilerFiller getProfiler(net.minecraft.world.level.Level level) {
        return null;
    }

    public static Supplier<ProfilerFiller> getProfilerSupplier(net.minecraft.world.level.Level level) {
        return () -> null;
    }

    // What only a client's level does.
    public static void addParticle(LevelReader level, ParticleOptions particle, double x, double y, double z, double dx, double dy, double dz) {}

    public static void addParticle(LevelReader level, ParticleOptions particle, boolean force, double x, double y, double z, double dx, double dy, double dz) {}

    private static void sound(LevelReader level, Player except, double x, double y, double z, Object sound, SoundSource source, float volume, float pitch) {
        HostLevel.sound(level, except, sound, source, new double[] {x, y, z, volume, pitch});
    }

    public static void playSound(LevelReader level, Player except, double x, double y, double z, SoundEvent sound, SoundSource source, float volume, float pitch) {
        sound(level, except, x, y, z, sound, source, volume, pitch);
    }

    public static void playSound(LevelReader level, Player except, BlockPos at, SoundEvent sound, SoundSource source, float volume, float pitch) {
        sound(level, except, at.getX() + 0.5, at.getY() + 0.5, at.getZ() + 0.5, sound, source, volume, pitch);
    }

    public static void playSound(LevelReader level, Player except, BlockPos at, SoundEvent sound, SoundSource source) {
        playSound(level, except, at, sound, source, 1.0F, 1.0F);
    }

    public static void playSound(LevelReader level, Player except, Entity entity, SoundEvent sound, SoundSource source, float volume, float pitch) {
        sound(level, except, entity.getX(), entity.getY(), entity.getZ(), sound, source, volume, pitch);
    }

    public static void playSeededSound(LevelReader level, Player except, double x, double y, double z, Holder<SoundEvent> sound, SoundSource source, float volume, float pitch, long seed) {
        sound(level, except, x, y, z, sound, source, volume, pitch);
    }

    public static void levelEvent(LevelReader level, Player except, int type, BlockPos at, int data) {
        HostLevel.event(level, except, type, at, data);
    }

    public static void levelEvent(LevelReader level, int type, BlockPos at, int data) {
        HostLevel.event(level, null, type, at, data);
    }

    public static void playLocalSound(LevelReader level, double x, double y, double z, SoundEvent sound, SoundSource source, float volume, float pitch, boolean delay) {}

    public static void playLocalSound(LevelReader level, Entity entity, SoundEvent sound, SoundSource source, float volume, float pitch) {}

    // ---- Entities ----

    private static List<Entity> entities(LevelReader level, Entity except, AABB box) {
        return HostLevel.entities(level, except, box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ);
    }

    public static List<Entity> getEntities(LevelReader level, Entity except, AABB box, Predicate<? super Entity> filter) {
        List<Entity> found = new ArrayList<>();
        for (Entity entity : entities(level, except, box)) {
            if (filter.test(entity)) {
                found.add(entity);
            }
        }
        return found;
    }

    public static List<Entity> getEntities(LevelReader level, Entity except, AABB box) {
        return getEntities(level, except, box, EntitySelector.NO_SPECTATORS);
    }

    public static <T extends Entity> List<T> getEntities(LevelReader level, EntityTypeTest<Entity, T> test, AABB box, Predicate<? super T> filter) {
        List<T> found = new ArrayList<>();
        for (Entity entity : entities(level, null, box)) {
            T cast = test.tryCast(entity);
            if (cast != null && filter.test(cast)) {
                found.add(cast);
            }
        }
        return found;
    }

    @SuppressWarnings("unchecked")
    public static <T extends Entity> List<T> getEntitiesOfClass(LevelReader level, Class<T> of, AABB box, Predicate<? super T> filter) {
        List<T> found = new ArrayList<>();
        for (Entity entity : entities(level, null, box)) {
            if (of.isInstance(entity) && filter.test((T) entity)) {
                found.add((T) entity);
            }
        }
        return found;
    }

    public static <T extends Entity> List<T> getEntitiesOfClass(LevelReader level, Class<T> of, AABB box) {
        return getEntitiesOfClass(level, of, box, EntitySelector.NO_SPECTATORS);
    }

    public static <T extends LivingEntity> List<T> getNearbyEntities(LevelReader level, Class<T> of, TargetingConditions conditions, LivingEntity source, AABB box) {
        List<T> found = new ArrayList<>();
        for (T entity : getEntitiesOfClass(level, of, box, living -> true)) {
            if (entity != source && conditions.test(source, entity)) {
                found.add(entity);
            }
        }
        return found;
    }

    public static <T extends LivingEntity> T getNearestEntity(LevelReader level, List<? extends T> from, TargetingConditions conditions, LivingEntity source, double x, double y, double z) {
        double nearest = -1.0;
        T found = null;
        for (T entity : from) {
            if (conditions.test(source, entity)) {
                double distance = entity.distanceToSqr(x, y, z);
                if (nearest == -1.0 || distance < nearest) {
                    nearest = distance;
                    found = entity;
                }
            }
        }
        return found;
    }

    public static <T extends LivingEntity> T getNearestEntity(LevelReader level, Class<? extends T> of, TargetingConditions conditions, LivingEntity source, double x, double y, double z, AABB box) {
        return getNearestEntity(level, getEntitiesOfClass(level, of, box, living -> true), conditions, source, x, y, z);
    }

    public static Player getNearestPlayer(LevelReader level, double x, double y, double z, double within, Predicate<Entity> filter) {
        double nearest = -1.0;
        Player found = null;
        for (Player player : HostLevel.players(level)) {
            if (filter == null || filter.test(player)) {
                double distance = player.distanceToSqr(x, y, z);
                if ((within < 0.0 || distance < within * within) && (nearest == -1.0 || distance < nearest)) {
                    nearest = distance;
                    found = player;
                }
            }
        }
        return found;
    }

    public static Player getNearestPlayer(LevelReader level, Entity from, double within) {
        return getNearestPlayer(level, from.getX(), from.getY(), from.getZ(), within, false);
    }

    public static Player getNearestPlayer(LevelReader level, double x, double y, double z, double within, boolean creative) {
        Predicate<Entity> filter = creative ? EntitySelector.NO_CREATIVE_OR_SPECTATOR : EntitySelector.NO_SPECTATORS;
        return getNearestPlayer(level, x, y, z, within, filter);
    }

    public static Player getNearestPlayer(LevelReader level, TargetingConditions conditions, LivingEntity source) {
        return getNearestEntity(level, HostLevel.players(level), conditions, source, source.getX(), source.getY(), source.getZ());
    }

    public static Player getNearestPlayer(LevelReader level, TargetingConditions conditions, LivingEntity source, double x, double y, double z) {
        return getNearestEntity(level, HostLevel.players(level), conditions, source, x, y, z);
    }

    public static Player getNearestPlayer(LevelReader level, TargetingConditions conditions, double x, double y, double z) {
        return getNearestEntity(level, HostLevel.players(level), conditions, null, x, y, z);
    }

    public static List<Player> getNearbyPlayers(LevelReader level, TargetingConditions conditions, LivingEntity source, AABB box) {
        List<Player> found = new ArrayList<>();
        for (Player player : HostLevel.players(level)) {
            if (box.contains(player.getX(), player.getY(), player.getZ()) && conditions.test(source, player)) {
                found.add(player);
            }
        }
        return found;
    }

    public static boolean hasNearbyAlivePlayer(LevelReader level, double x, double y, double z, double within) {
        for (Player player : HostLevel.players(level)) {
            if (EntitySelector.NO_SPECTATORS.test(player) && EntitySelector.LIVING_ENTITY_STILL_ALIVE.test(player)) {
                double distance = player.distanceToSqr(x, y, z);
                if (within < 0.0 || distance < within * within) {
                    return true;
                }
            }
        }
        return false;
    }

    public static Player getPlayerByUUID(LevelReader level, UUID id) {
        for (Player player : HostLevel.players(level)) {
            if (id.equals(player.getUUID())) {
                return player;
            }
        }
        return null;
    }

    public static List<Player> players(LevelReader level) {
        return HostLevel.players(level);
    }

    public static List<Player> getPlayers(LevelReader level, Predicate<? super Player> filter) {
        List<Player> found = new ArrayList<>();
        for (Player player : HostLevel.players(level)) {
            if (filter.test(player)) {
                found.add(player);
            }
        }
        return found;
    }

    public static boolean isUnobstructed(LevelReader level, Entity except, VoxelShape shape) {
        if (shape.isEmpty()) {
            return true;
        }
        for (Entity entity : getEntities(level, except, shape.bounds())) {
            if (!entity.isRemoved() && entity.blocksBuilding
                    && (except == null || !entity.isPassengerOfSameVehicle(except))
                    && Shapes.joinIsNotEmpty(shape, Shapes.create(entity.getBoundingBox()), BooleanOp.AND)) {
                return false;
            }
        }
        return true;
    }

    public static boolean isUnobstructed(LevelReader level, Entity entity) {
        return isUnobstructed(level, entity, Shapes.create(entity.getBoundingBox()));
    }

    public static List<VoxelShape> getEntityCollisions(LevelReader level, Entity entity, AABB box) {
        List<VoxelShape> shapes = new ArrayList<>();
        if (box.getSize() < 1.0E-7) {
            return shapes;
        }
        for (Entity other : entities(level, entity, box.inflate(1.0E-7))) {
            boolean collides = entity == null
                ? EntitySelector.CAN_BE_COLLIDED_WITH.test(other)
                : EntitySelector.NO_SPECTATORS.test(other) && entity.canCollideWith(other);
            if (collides) {
                shapes.add(Shapes.create(other.getBoundingBox()));
            }
        }
        return shapes;
    }

    // ---- Collisions ----

    private static double[] collisions(BlockGetter level, Entity entity, AABB box) {
        return HostLevel.collisions(level, entity, box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ);
    }

    public static Iterable<VoxelShape> getBlockCollisions(BlockGetter level, Entity entity, AABB box) {
        double[] boxes = collisions(level, entity, box);
        List<VoxelShape> shapes = new ArrayList<>();
        for (int i = 0; i < boxes.length; i += 9) {
            shapes.add(Shapes.create(boxes[i + 3], boxes[i + 4], boxes[i + 5], boxes[i + 6], boxes[i + 7], boxes[i + 8]));
        }
        return shapes;
    }

    public static boolean noBlockCollision(LevelReader level, Entity entity, AABB box) {
        return collisions(level, entity, box).length == 0;
    }

    public static boolean noCollision(LevelReader level, Entity entity, AABB box) {
        return collisions(level, entity, box).length == 0
            && getEntityCollisions(level, entity, box).isEmpty()
            && (entity == null || !HostLevel.border(level, entity, box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ));
    }

    public static boolean noCollision(LevelReader level, Entity entity) {
        return noCollision(level, entity, entity.getBoundingBox());
    }

    public static boolean noCollision(LevelReader level, AABB box) {
        return noCollision(level, null, box);
    }

    public static boolean collidesWithSuffocatingBlock(LevelReader level, Entity entity, AABB box) {
        return any(level, 0, box);
    }

    public static Optional<BlockPos> findSupportingBlock(LevelReader level, Entity entity, AABB box) {
        double[] boxes = collisions(level, entity, box);
        BlockPos found = null;
        double nearest = Double.MAX_VALUE;
        for (int i = 0; i < boxes.length; i += 9) {
            BlockPos at = new BlockPos((int) boxes[i], (int) boxes[i + 1], (int) boxes[i + 2]);
            double distance = at.distToCenterSqr(entity.position());
            if (distance < nearest || distance == nearest && (found == null || found.compareTo(at) < 0)) {
                found = at;
                nearest = distance;
            }
        }
        return Optional.ofNullable(found);
    }

    public static Optional<Vec3> findFreePosition(LevelReader level, Entity entity, VoxelShape within, Vec3 from, double x, double y, double z) {
        if (within.isEmpty()) {
            return Optional.empty();
        }
        double[] boxes = collisions(level, entity, within.bounds().inflate(x, y, z));
        VoxelShape taken = Shapes.empty();
        for (int i = 0; i < boxes.length; i += 9) {
            AABB box = new AABB(boxes[i + 3], boxes[i + 4], boxes[i + 5], boxes[i + 6], boxes[i + 7], boxes[i + 8]);
            taken = Shapes.or(taken, Shapes.create(box.inflate(x / 2.0, y / 2.0, z / 2.0)));
        }
        return Shapes.join(within, taken, BooleanOp.ONLY_FIRST).closestPointTo(from);
    }

    private static boolean any(LevelReader level, int what, AABB box) {
        return HostLevel.any(level, what, box.minX, box.minY, box.minZ, box.maxX, box.maxY, box.maxZ);
    }

    public static boolean isFluidAtPosition(
        LevelReader level, BlockPos at, java.util.function.Predicate<net.minecraft.world.level.material.FluidState> wanted) {
        return wanted.test(level.getFluidState(at));
    }

    public static boolean isStateAtPosition(LevelReader level, BlockPos at, java.util.function.Predicate<BlockState> wanted) {
        return wanted.test(level.getBlockState(at));
    }

    public static boolean containsAnyLiquid(LevelReader level, AABB box) {
        return any(level, 1, box);
    }

    public static boolean hasChunksAt(LevelReader level, int x1, int z1, int x2, int z2) {
        return !HostLevel.any(level, 2, x1, 0, z1, x2, 0, z2);
    }

    public static boolean hasChunksAt(LevelReader level, int x1, int y1, int z1, int x2, int y2, int z2) {
        return y2 >= level.getMinBuildHeight() && y1 < level.getMaxBuildHeight() && hasChunksAt(level, x1, z1, x2, z2);
    }

    public static boolean hasChunksAt(LevelReader level, BlockPos from, BlockPos to) {
        return hasChunksAt(level, from.getX(), from.getY(), from.getZ(), to.getX(), to.getY(), to.getZ());
    }

    public static Stream<BlockState> getBlockStates(LevelReader level, AABB box) {
        List<BlockState> states = new ArrayList<>();
        BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos();
        for (int x = Mth.floor(box.minX); x <= Mth.floor(box.maxX); x++) {
            for (int y = Mth.floor(box.minY); y <= Mth.floor(box.maxY); y++) {
                for (int z = Mth.floor(box.minZ); z <= Mth.floor(box.maxZ); z++) {
                    states.add(level.getBlockState(at.set(x, y, z)));
                }
            }
        }
        return states.stream();
    }

    public static Stream<BlockState> getBlockStatesIfLoaded(LevelReader level, AABB box) {
        boolean loaded = hasChunksAt(level, Mth.floor(box.minX), Mth.floor(box.minY), Mth.floor(box.minZ),
            Mth.floor(box.maxX), Mth.floor(box.maxY), Mth.floor(box.maxZ));
        List<BlockState> none = new ArrayList<>();
        return loaded ? getBlockStates(level, box) : none.stream();
    }

    // ---- Rays ----

    private static BlockHitResult hit(BlockGetter level, ClipContext clip, BlockPos at) {
        Vec3 from = clip.getFrom();
        Vec3 to = clip.getTo();
        BlockState state = level.getBlockState(at);
        BlockHitResult block = null;
        if (!state.isAir()) {
            block = clip.getBlockShape(state, level, at).clip(from, to, at);
            if (block != null) {
                BlockHitResult inside = state.getInteractionShape(level, at).clip(from, to, at);
                if (inside != null && inside.getLocation().subtract(from).lengthSqr() < block.getLocation().subtract(from).lengthSqr()) {
                    block = block.withDirection(inside.getDirection());
                }
            }
        }
        net.minecraft.world.level.material.FluidState held = level.getFluidState(at);
        BlockHitResult fluid = held.isEmpty() ? null : clip.getFluidShape(held, level, at).clip(from, to, at);
        double toBlock = block == null ? Double.MAX_VALUE : from.distanceToSqr(block.getLocation());
        double toFluid = fluid == null ? Double.MAX_VALUE : from.distanceToSqr(fluid.getLocation());
        return toBlock <= toFluid ? block : fluid;
    }

    public static BlockHitResult clip(BlockGetter level, ClipContext clip) {
        Vec3 from = clip.getFrom();
        Vec3 to = clip.getTo();
        if (!from.equals(to)) {
            double tx = Mth.lerp(-1.0E-7, to.x, from.x);
            double ty = Mth.lerp(-1.0E-7, to.y, from.y);
            double tz = Mth.lerp(-1.0E-7, to.z, from.z);
            double fx = Mth.lerp(-1.0E-7, from.x, to.x);
            double fy = Mth.lerp(-1.0E-7, from.y, to.y);
            double fz = Mth.lerp(-1.0E-7, from.z, to.z);
            int x = Mth.floor(fx);
            int y = Mth.floor(fy);
            int z = Mth.floor(fz);
            BlockPos.MutableBlockPos at = new BlockPos.MutableBlockPos(x, y, z);
            BlockHitResult found = hit(level, clip, at);
            if (found != null) {
                return found;
            }
            double dx = tx - fx;
            double dy = ty - fy;
            double dz = tz - fz;
            int sx = Mth.sign(dx);
            int sy = Mth.sign(dy);
            int sz = Mth.sign(dz);
            double stepX = sx == 0 ? Double.MAX_VALUE : sx / dx;
            double stepY = sy == 0 ? Double.MAX_VALUE : sy / dy;
            double stepZ = sz == 0 ? Double.MAX_VALUE : sz / dz;
            double nextX = stepX * (sx > 0 ? 1.0 - Mth.frac(fx) : Mth.frac(fx));
            double nextY = stepY * (sy > 0 ? 1.0 - Mth.frac(fy) : Mth.frac(fy));
            double nextZ = stepZ * (sz > 0 ? 1.0 - Mth.frac(fz) : Mth.frac(fz));
            while (nextX <= 1.0 || nextY <= 1.0 || nextZ <= 1.0) {
                if (nextX < nextY) {
                    if (nextX < nextZ) {
                        x += sx;
                        nextX += stepX;
                    } else {
                        z += sz;
                        nextZ += stepZ;
                    }
                } else if (nextY < nextZ) {
                    y += sy;
                    nextY += stepY;
                } else {
                    z += sz;
                    nextZ += stepZ;
                }
                found = hit(level, clip, at.set(x, y, z));
                if (found != null) {
                    return found;
                }
            }
        }
        Vec3 back = from.subtract(to);
        return BlockHitResult.miss(to, Direction.getNearest(back.x, back.y, back.z), BlockPos.containing(to));
    }

    // ---- Light, places ----

    public static int getMaxLocalRawBrightness(LevelReader level, BlockPos at) {
        return getMaxLocalRawBrightness(level, at, level.getSkyDarken());
    }

    public static int getMaxLocalRawBrightness(LevelReader level, BlockPos at, int darken) {
        boolean inside = at.getX() >= -30000000 && at.getZ() >= -30000000 && at.getX() < 30000000 && at.getZ() < 30000000;
        return inside ? level.getRawBrightness(at, darken) : 15;
    }

    public static float getLightLevelDependentMagicValue(LevelReader level, BlockPos at) {
        float light = getMaxLocalRawBrightness(level, at) / 15.0F;
        return Mth.lerp(level.dimensionType().ambientLight(), light / (4.0F - 3.0F * light), 1.0F);
    }

    public static float getPathfindingCostFromLightLevels(LevelReader level, BlockPos at) {
        return getLightLevelDependentMagicValue(level, at) - 0.5F;
    }

    public static boolean isWaterAt(LevelReader level, BlockPos at) {
        return level.getFluidState(at).is(net.minecraft.tags.FluidTags.WATER);
    }

    public static boolean isInWorldBounds(LevelReader level, BlockPos at) {
        return !level.isOutsideBuildHeight(at) && horizontal(at);
    }

    public static boolean isInSpawnableBounds(BlockPos at) {
        return at.getY() >= -20000000 && at.getY() < 20000000 && horizontal(at);
    }

    private static boolean horizontal(BlockPos at) {
        return at.getX() >= -30000000 && at.getZ() >= -30000000 && at.getX() < 30000000 && at.getZ() < 30000000;
    }

    public static boolean shouldTickDeath(LevelReader level, Entity entity) {
        return true;
    }

    // ---- What the clients are told ----

    public static void broadcastEntityEvent(LevelReader level, Entity entity, byte event) {
        Packets.broadcast(entity, true, new net.minecraft.network.protocol.game.ClientboundEntityEventPacket(entity, event));
    }

    public static void broadcastDamageEvent(LevelReader level, Entity entity, DamageSource source) {
        Packets.broadcast(entity, true, new net.minecraft.network.protocol.game.ClientboundDamageEventPacket(entity, source));
    }

    // ---- What `HostLevel` gives as numbers ----

    private static final float[] MOON_BRIGHTNESS = {1.0F, 0.75F, 0.5F, 0.25F, 0.0F, 0.25F, 0.5F, 0.75F};

    public static net.minecraft.world.Difficulty getDifficulty(LevelReader level) {
        return net.minecraft.world.Difficulty.byId(HostLevel.difficulty(level));
    }

    // shortcut: the time players spent in the chunk counts as none; read the chunk's when the
    // engine keeps it.
    public static net.minecraft.world.DifficultyInstance getCurrentDifficultyAt(net.minecraft.world.level.Level level, BlockPos at) {
        return new net.minecraft.world.DifficultyInstance(
            getDifficulty(level), level.getDayTime(), 0L, MOON_BRIGHTNESS[level.getMoonPhase()]);
    }

    public static BlockPos getHeightmapPos(
            net.minecraft.world.level.Level level, net.minecraft.world.level.levelgen.Heightmap.Types type, BlockPos at) {
        return new BlockPos(at.getX(), level.getHeight(type, at.getX(), at.getZ()), at.getZ());
    }

    public static int sendParticles(
            net.minecraft.server.level.ServerLevel level, ParticleOptions particle, double x, double y, double z, int count,
            double dx, double dy, double dz, double speed) {
        return HostLevel.particles(level, particle, count, new double[] {x, y, z, dx, dy, dz, speed});
    }
}
