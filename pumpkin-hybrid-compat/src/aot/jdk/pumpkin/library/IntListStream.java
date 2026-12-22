/* The `IntStream` of `ListStream.mapToInt`, `IntStream.of` and `IntStream.range`. */
package pumpkin.library;

import java.util.ArrayList;
import java.util.function.IntConsumer;
import java.util.function.IntFunction;

public final class IntListStream {
    private final int[] values;

    IntListStream(int[] values) {
        this.values = values;
    }

    public static IntListStream of(int[] values) {
        return new IntListStream(values);
    }

    public static IntListStream range(int from, int to) {
        int[] values = new int[to > from ? to - from : 0];
        for (int i = 0; i < values.length; i++) {
            values[i] = from + i;
        }
        return new IntListStream(values);
    }

    public static IntListStream empty() {
        return new IntListStream(new int[0]);
    }

    public IntListStream limit(long most) {
        if (most < 0) {
            throw new IllegalArgumentException(Long.toString(most));
        }
        int[] kept = new int[most < values.length ? (int) most : values.length];
        for (int i = 0; i < kept.length; i++) {
            kept[i] = values[i];
        }
        return new IntListStream(kept);
    }

    /** `IntStream.sum`: in `int`, overflowing as `Integer::sum`. */
    public int sum() {
        int total = 0;
        for (int value : values) {
            total += value;
        }
        return total;
    }

    public long count() {
        return values.length;
    }

    public int[] toArray() {
        int[] copy = new int[values.length];
        for (int i = 0; i < copy.length; i++) {
            copy[i] = values[i];
        }
        return copy;
    }

    public void forEach(IntConsumer action) {
        for (int value : values) {
            action.accept(value);
        }
    }

    public ListStream boxed() {
        ArrayList<Object> boxed = new ArrayList<>();
        for (int value : values) {
            boxed.add(Integer.valueOf(value));
        }
        return ListStream.of(boxed);
    }

    /** shortcut: maps every element at once, not as the stages after it ask for them. */
    public ListStream mapToObj(IntFunction<Object> mapper) {
        ArrayList<Object> mapped = new ArrayList<>();
        for (int value : values) {
            mapped.add(mapper.apply(value));
        }
        return ListStream.of(mapped);
    }
}
