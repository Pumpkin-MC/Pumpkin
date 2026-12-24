/*
 * The host's entity primitives under the library's models: what the server answers of one of
 * its entities. No class file of it is compiled: its calls are the server's. Kept here as the
 * contract.
 */
package pumpkin.library;

public final class HostEntities {
    private HostEntities() {}

    /** The high half of the entity's UUID. */
    public static native long uuidMost(Object entity);

    /** The low half of the entity's UUID. */
    public static native long uuidLeast(Object entity);

    /** Whether the entity is one of the server's, which ticks it, and not an object of the mod's. */
    public static native boolean hosted(Object entity);
}
