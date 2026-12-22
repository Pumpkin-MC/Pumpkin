/* `ListTag`'s methods that take the module's own collections. See `HostCodec`. */
package pumpkin.codecs;

import java.util.Collection;

public final class ListTag {
    private ListTag() {}

    public static boolean addAll(net.minecraft.nbt.ListTag list, Collection<? extends net.minecraft.nbt.Tag> tags) {
        for (net.minecraft.nbt.Tag tag : tags) {
            list.add(tag);
        }
        return !tags.isEmpty();
    }
}
