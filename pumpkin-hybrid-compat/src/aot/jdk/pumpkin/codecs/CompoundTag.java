/* `CompoundTag.CODEC`, and its methods that give the module's own objects. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.Dynamic;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import net.minecraft.core.UUIDUtil;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.Tag;
import pumpkin.library.HostCodecs;

public final class CompoundTag {
    public static final Codec<net.minecraft.nbt.CompoundTag> CODEC = Codec.PASSTHROUGH.comapFlatMap(
        dynamic -> {
            Tag tag = dynamic.convert(NbtOps.INSTANCE).getValue();
            return tag instanceof net.minecraft.nbt.CompoundTag compound
                ? DataResult.success(compound == dynamic.getValue() ? compound.copy() : compound)
                : DataResult.error(() -> "Not a compound tag: " + tag);
        },
        compound -> new Dynamic<>(NbtOps.INSTANCE, compound.copy()));

    private CompoundTag() {}

    public static Set<String> getAllKeys(net.minecraft.nbt.CompoundTag tag) {
        Set<String> keys = new LinkedHashSet<>();
        for (String key : HostCodecs.keys(tag)) {
            keys.add(key);
        }
        return keys;
    }

    public static Set<Map.Entry<String, Tag>> entrySet(net.minecraft.nbt.CompoundTag tag) {
        Map<String, Tag> entries = new LinkedHashMap<>();
        for (String key : HostCodecs.keys(tag)) {
            entries.put(key, tag.get(key));
        }
        return entries.entrySet();
    }

    public static void putUUID(net.minecraft.nbt.CompoundTag tag, String key, UUID id) {
        tag.putIntArray(key, UUIDUtil.uuidToIntArray(id));
    }

    public static UUID getUUID(net.minecraft.nbt.CompoundTag tag, String key) {
        int[] parts = tag.getIntArray(key);
        if (parts.length != 4) {
            throw new IllegalArgumentException("Expected UUID-Array to be of length 4, but found " + parts.length + ".");
        }
        return UUIDUtil.uuidFromIntArray(parts);
    }

    public static boolean hasUUID(net.minecraft.nbt.CompoundTag tag, String key) {
        return tag.contains(key, Tag.TAG_INT_ARRAY) && tag.getIntArray(key).length == 4;
    }
}
