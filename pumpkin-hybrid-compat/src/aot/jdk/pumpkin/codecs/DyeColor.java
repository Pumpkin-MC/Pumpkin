/* `DyeColor.CODEC`, over the server's colours. See `HostCodec`. */
package pumpkin.codecs;

public final class DyeColor {
    public static final net.minecraft.util.StringRepresentable.EnumCodec<net.minecraft.world.item.DyeColor> CODEC =
        StringRepresentable.fromEnum(() -> net.minecraft.world.item.DyeColor.values());

    private DyeColor() {}
}
