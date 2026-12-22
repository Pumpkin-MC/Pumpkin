/* `HolderLookup.Provider`'s ops. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.DynamicOps;
import net.minecraft.core.HolderLookup;
import net.minecraft.resources.RegistryOps;

public final class HolderLookup_Provider {
    private HolderLookup_Provider() {}

    public static <T> RegistryOps<T> createSerializationContext(HolderLookup.Provider registries, DynamicOps<T> ops) {
        return RegistryOps.create(ops, registries);
    }
}
