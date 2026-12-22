/* `MinMaxBounds.Doubles.CODEC`. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.datafixers.util.Either;
import com.mojang.serialization.Codec;
import com.mojang.serialization.DataResult;
import com.mojang.serialization.codecs.RecordCodecBuilder;
import java.util.Optional;
import net.minecraft.advancements.critereon.MinMaxBounds.Doubles;

public final class MinMaxBounds_Doubles {
    private static final Codec<Doubles> BOUNDS = RecordCodecBuilder.create(instance -> instance.group(
        Codec.DOUBLE.optionalFieldOf("min").forGetter(bounds -> bounds.min()),
        Codec.DOUBLE.optionalFieldOf("max").forGetter(bounds -> bounds.max())
    ).apply(instance, (min, max) -> between(min, max)));
    public static final Codec<Doubles> CODEC = Codec.either(BOUNDS, Codec.DOUBLE).xmap(
        either -> either.map(bounds -> bounds, exact -> Doubles.exactly(exact)),
        bounds -> {
            Optional<Double> min = bounds.min();
            return min.isPresent() && min.equals(bounds.max())
                ? Either.<Doubles, Double>right(min.get())
                : Either.<Doubles, Double>left(bounds);
        });

    private MinMaxBounds_Doubles() {}

    private static Doubles between(Optional<Double> min, Optional<Double> max) {
        if (min.isPresent()) {
            return max.isPresent() ? Doubles.between(min.get(), max.get()) : Doubles.atLeast(min.get());
        }
        return max.isPresent() ? Doubles.atMost(max.get()) : Doubles.ANY;
    }
}
