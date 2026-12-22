/* The `LongStream` of `ListStream.mapToLong` and `LongStream.of`. */
package pumpkin.library;

import java.util.ArrayList;
import java.util.function.LongConsumer;
import java.util.function.LongFunction;

public final class LongListStream {
    private final long[] values;

    LongListStream(long[] values) {
        this.values = values;
    }

    public static LongListStream of(long[] values) {
        return new LongListStream(values);
    }

    public static LongListStream empty() {
        return new LongListStream(new long[0]);
    }

    public LongListStream limit(long most) {
        if (most < 0) {
            throw new IllegalArgumentException(Long.toString(most));
        }
        long[] kept = new long[most < values.length ? (int) most : values.length];
        for (int i = 0; i < kept.length; i++) {
            kept[i] = values[i];
        }
        return new LongListStream(kept);
    }

    /** `LongStream.sum`: in `long`, overflowing as `Long::sum`. */
    public long sum() {
        long total = 0;
        for (long value : values) {
            total += value;
        }
        return total;
    }

    public long count() {
        return values.length;
    }

    public long[] toArray() {
        long[] copy = new long[values.length];
        for (int i = 0; i < copy.length; i++) {
            copy[i] = values[i];
        }
        return copy;
    }

    public void forEach(LongConsumer action) {
        for (long value : values) {
            action.accept(value);
        }
    }

    public ListStream boxed() {
        ArrayList<Object> boxed = new ArrayList<>();
        for (long value : values) {
            boxed.add(Long.valueOf(value));
        }
        return ListStream.of(boxed);
    }

    /** shortcut: maps every element at once, not as the stages after it ask for them. */
    public ListStream mapToObj(LongFunction<Object> mapper) {
        ArrayList<Object> mapped = new ArrayList<>();
        for (long value : values) {
            mapped.add(mapper.apply(value));
        }
        return ListStream.of(mapped);
    }
}
