/*
 * The codec of an object the server holds, as `ItemStack.CODEC`: its data crosses to the host
 * as NBT, whatever the ops. `pumpkin.codecs` has the static fields and methods of Minecraft's
 * classes that give codecs, each class by its simple name (`general_mixins::minecraft_codecs`);
 * a field without one here is a `HostCodec` of its name. Compiled into `codecs/` by
 *   javac --release 25 -cp <Minecraft 1.21.1, by Mojang's names>:<its libraries> -d <out> *.java
 */
package pumpkin.codecs;

import com.mojang.datafixers.util.Pair;
import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.DynamicOps;
import com.mojang.serialization.MapCodec;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.Tag;
import pumpkin.library.HostCodecs;

public final class HostCodec implements Codec<Object> {
    private final String type;

    private HostCodec(String type) {
        this.type = type;
    }

    public static Codec<Object> of(String type) {
        return new HostCodec(type);
    }

    public static MapCodec<Object> mapOf(String type) {
        return MapCodec.assumeMapUnsafe(new HostCodec(type));
    }

    @Override
    public <T> DataResult<Pair<Object, T>> decode(DynamicOps<T> ops, T input) {
        Tag data = ops.convertTo(NbtOps.INSTANCE, input);
        Object value = HostCodecs.decode(type, data);
        if (value == null) {
            return DataResult.error(() -> "Not a valid " + type + ": " + input);
        }
        return DataResult.success(Pair.of(value, ops.empty()));
    }

    @Override
    public <T> DataResult<T> encode(Object value, DynamicOps<T> ops, T prefix) {
        Tag written = HostCodecs.encode(type, value);
        if (written == null) {
            return DataResult.error(() -> type + " has no data to write");
        }
        T data = NbtOps.INSTANCE.convertTo(ops, written);
        return prefix == ops.empty() ? DataResult.success(data)
            : ops.getMap(data).flatMap(map -> ops.mergeToMap(prefix, map));
    }

    @Override
    public String toString() {
        return "HostCodec[" + type + "]";
    }
}
