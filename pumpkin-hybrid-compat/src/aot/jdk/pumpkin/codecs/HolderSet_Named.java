/* A tag's holders, over what the host answers of them. See `HostCodec`. */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.List;
import java.util.Optional;
import java.util.stream.Stream;
import net.minecraft.core.Holder;
import net.minecraft.core.HolderSet;
import net.minecraft.util.RandomSource;

public final class HolderSet_Named {
    private HolderSet_Named() {}

    public static <T> Optional<Holder<T>> getRandomElement(HolderSet.Named<T> set, RandomSource random) {
        return set.size() == 0 ? Optional.empty() : Optional.of(set.get(random.nextInt(set.size())));
    }

    public static <T> Stream<Holder<T>> stream(HolderSet.Named<T> set) {
        return list(set).stream();
    }

    private static <T> List<Holder<T>> list(HolderSet.Named<T> set) {
        List<Holder<T>> all = new ArrayList<>(set.size());
        for (int index = 0; index < set.size(); index++) {
            all.add(set.get(index));
        }
        return all;
    }
}
