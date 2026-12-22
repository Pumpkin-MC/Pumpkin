/* A number tag's boxed value. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.nbt.Tag;

public final class NumericTag {
    private NumericTag() {}

    public static Number getAsNumber(net.minecraft.nbt.NumericTag tag) {
        return switch (tag.getId()) {
            case Tag.TAG_BYTE -> (Number) Byte.valueOf(tag.getAsByte());
            case Tag.TAG_SHORT -> (Number) Short.valueOf(tag.getAsShort());
            case Tag.TAG_INT -> (Number) Integer.valueOf(tag.getAsInt());
            case Tag.TAG_LONG -> (Number) Long.valueOf(tag.getAsLong());
            case Tag.TAG_FLOAT -> (Number) Float.valueOf(tag.getAsFloat());
            default -> (Number) Double.valueOf(tag.getAsDouble());
        };
    }
}
