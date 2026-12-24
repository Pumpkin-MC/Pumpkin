/* `Util`'s methods over the module's own objects, which Minecraft's classes call. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.DataResult;
import java.util.HashMap;
import java.util.List;
import java.util.Optional;
import java.util.function.Consumer;
import java.util.function.Supplier;
import java.util.function.ToIntFunction;
import java.util.stream.IntStream;
import net.minecraft.util.RandomSource;

public final class Util {
    private Util() {}

    public static <T> T make(Supplier<T> factory) {
        return factory.get();
    }

    public static <T> T make(T made, Consumer<? super T> consumer) {
        consumer.accept(made);
        return made;
    }

    public static <T> T getRandom(List<T> list, RandomSource random) {
        return list.get(random.nextInt(list.size()));
    }

    public static <T> T getRandom(T[] array, RandomSource random) {
        return array[random.nextInt(array.length)];
    }

    public static <T> Optional<T> ifElse(Optional<T> value, Consumer<T> present, Runnable absent) {
        if (value.isPresent()) {
            present.accept(value.get());
        } else {
            absent.run();
        }
        return value;
    }

    /** Each element's index, -1 for one that is not in the list. */
    public static <T> ToIntFunction<T> createIndexLookup(List<T> list) {
        HashMap<T, Integer> indices = new HashMap<>();
        for (int i = 0; i < list.size(); i++) {
            indices.put(list.get(i), i);
        }
        return element -> indices.getOrDefault(element, -1).intValue();
    }

    /** Whether every row of a grid reads the same from both sides. */
    public static <T> boolean isSymmetrical(int width, int height, List<T> grid) {
        for (int y = 0; y < height; y++) {
            for (int x = 0; x < width / 2; x++) {
                if (!grid.get(x + y * width).equals(grid.get(width - 1 - x + y * width))) {
                    return false;
                }
            }
        }
        return true;
    }

    public static <T extends Throwable> T pauseInIde(T error) {
        return error;
    }

    public static DataResult<int[]> fixedSize(IntStream source, int size) {
        int[] values = source.limit(size + 1).toArray();
        if (values.length == size) {
            return DataResult.success(values);
        }
        String message = "Input is not a list of " + size + " ints";
        if (values.length < size) {
            return DataResult.error(() -> message);
        }
        int[] kept = new int[size];
        for (int i = 0; i < size; i++) {
            kept[i] = values[i];
        }
        return DataResult.error(() -> message, kept);
    }

    public static <T> DataResult<List<T>> fixedSize(List<T> source, int size) {
        if (source.size() == size) {
            return DataResult.success(source);
        }
        String message = "Input is not a list of " + size + " elements";
        return source.size() > size
            ? DataResult.error(() -> message, source.subList(0, size))
            : DataResult.error(() -> message);
    }
}
