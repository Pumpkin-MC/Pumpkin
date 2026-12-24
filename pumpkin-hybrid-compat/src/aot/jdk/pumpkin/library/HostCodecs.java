/*
 * The host's side of the codecs of its own objects (`pumpkin.codecs.HostCodec`). No class file
 * of it is compiled: its calls are the server's. Kept here as the contract.
 */
package pumpkin.library;

import net.minecraft.nbt.Tag;

public final class HostCodecs {
    private HostCodecs() {}

    /** The object `type`'s data describes, or null when it describes none. */
    public static native Object decode(String type, Tag data);

    /** `value` as `type`'s data, or null when it has none. */
    public static native Tag encode(String type, Object value);

    /** A compound's keys. */
    public static native String[] keys(Tag compound);

    /** `value` as `type`'s network bytes, or null when it has none. */
    public static native byte[] toBytes(String type, Object value);

    /** The object at the start of `bytes`; `bytesRead` then tells where it ends. */
    public static native Object fromBytes(String type, byte[] bytes);

    /** How many bytes the last `fromBytes` read, or -1 when it could not. */
    public static native int bytesRead();

    /** `NonNullList.clear`: one with a fixed size goes back to the value it was made of. */
    public static native void clearList(Object list);
}
