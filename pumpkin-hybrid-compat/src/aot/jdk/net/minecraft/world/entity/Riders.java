/*
 * What the server calls of a mod's vehicle that only its own package may: the server decides who
 * rides whom, and the vehicle's object keeps its riders as vanilla's `startRiding` leaves them.
 */
package net.minecraft.world.entity;

public final class Riders {
    private Riders() {}

    public static boolean accepts(Object vehicle, Object passenger) {
        return ((Entity) vehicle).couldAcceptPassenger() && ((Entity) vehicle).canAddPassenger((Entity) passenger);
    }

    public static void add(Object vehicle, Object passenger) {
        ((Entity) vehicle).addPassenger((Entity) passenger);
    }

    public static void remove(Object vehicle, Object passenger) {
        ((Entity) vehicle).removePassenger((Entity) passenger);
    }

    /** The vehicle's driver's client moved it up or down by `y`. */
    public static void moved(Object moved, double y, boolean onGround) {
        Entity vehicle = (Entity) moved;
        vehicle.setOnGround(onGround);
        vehicle.checkFallDamage(y, onGround, vehicle.getBlockStateOn(), vehicle.getOnPos());
    }
}
