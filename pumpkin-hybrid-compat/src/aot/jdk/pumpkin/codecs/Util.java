/* `Util.fixedSize`, which codecs of a known length use. See `HostCodec`. */
package pumpkin.codecs;

import com.mojang.serialization.DataResult;
import java.util.List;
import java.util.stream.IntStream;

public final class Util {
    private Util() {}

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
