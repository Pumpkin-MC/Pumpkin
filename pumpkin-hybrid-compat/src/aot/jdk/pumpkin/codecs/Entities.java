/*
 * What the host calls to make and run a mod's entities, whose classes compile with Minecraft's
 * own (`remap::official`), and the values the host hands them.
 */
package pumpkin.codecs;

import net.minecraft.core.Direction;
import net.minecraft.world.damagesource.DamageEffects;
import net.minecraft.world.damagesource.DamageScaling;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.damagesource.DamageSources;
import net.minecraft.world.damagesource.DamageType;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityDimensions;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.ai.attributes.AttributeSupplier;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;

public final class Entities {
    private Entities() {}

    public static Object slot(int ordinal) {
        return EquipmentSlot.values()[ordinal];
    }

    /** `Direction` (0), its `Axis` (1), `Plane` (2) or `AxisDirection` (3) of that ordinal. */
    public static Object direction(int kind, int ordinal) {
        return switch (kind) {
            case 0 -> Direction.values()[ordinal];
            case 1 -> Direction.Axis.values()[ordinal];
            case 2 -> Direction.Plane.values()[ordinal];
            default -> Direction.AxisDirection.values()[ordinal];
        };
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

    /** Position, movement, rotations, head and body rotation, on ground, removed and id. */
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
        };
    }

    public static String uuid(Object entity) {
        return ((Entity) entity).getStringUUID();
    }

    public static Object type(Object entity) {
        return ((Entity) entity).getType();
    }

    public static boolean hurt(Object entity, Object source, float amount) {
        return ((Entity) entity).hurt((DamageSource) source, amount);
    }
}
