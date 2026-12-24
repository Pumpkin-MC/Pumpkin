/*
 * A sequential stream over a collection, for the chains the frontend runs: `stream()` of a
 * collection becomes `ListStream.of(c)` and `Stream`'s and `IntStream`'s calls become calls to
 * these classes. Like the JDK's, it is lazy: each element goes through the intermediate stages
 * (`map`, `filter`, `peek`, `flatMap`) before the next one, so side effects keep the JDK's
 * order and `findFirst` or `anyMatch` stop early; `sorted` and `distinct` gather what came
 * before them. A call it lacks reports unsupported.
 * shortcut: `toList()` gives a modifiable list, `concat` gathers both streams first and
 * `collect` takes a supplier, an accumulator and a combiner, or one of `Gathered`'s collectors.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/ListStream.java src/aot/jdk/pumpkin/library/IntListStream.java
 */
package pumpkin.library;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Comparator;
import java.util.HashSet;
import java.util.List;
import java.util.Optional;
import java.util.function.BiConsumer;
import java.util.function.Consumer;
import java.util.function.Function;
import java.util.function.IntFunction;
import java.util.function.Predicate;
import java.util.function.Supplier;
import java.util.function.ToIntFunction;

public final class ListStream {
    private static final int MAP = 0;
    private static final int FILTER = 1;
    private static final int PEEK = 2;
    private static final int FLAT_MAP = 3;

    private static final int COLLECT = 0;
    private static final int EACH = 1;
    private static final int FIRST = 2;
    private static final int ANY = 3;
    private static final int ALL = 4;
    private static final int COUNT = 5;

    private ArrayList<Object> elements = new ArrayList<>();
    private int[] kinds = new int[4];
    private Object[] functions = new Object[4];
    private int stages;

    private int mode;
    private Object action;
    private ArrayList<Object> out;
    private Object found;
    private boolean hit;
    private long counted;

    private ListStream() {}

    public static ListStream of(Collection<?> c) {
        ListStream stream = new ListStream();
        for (Object e : c) {
            stream.elements.add(e);
        }
        return stream;
    }

    public static ListStream of(Object[] values) {
        ListStream stream = new ListStream();
        for (Object e : values) {
            stream.elements.add(e);
        }
        return stream;
    }

    public static ListStream of(Object value) {
        ListStream stream = new ListStream();
        stream.elements.add(value);
        return stream;
    }

    /** `Optional.stream()`: its value, or nothing. */
    public static ListStream ofOptional(Optional<?> optional) {
        ListStream stream = new ListStream();
        if (optional.isPresent()) {
            stream.elements.add(optional.get());
        }
        return stream;
    }

    /** `Iterable.spliterator()`, which only `StreamSupport.stream` reads (`same`). */
    public static ListStream ofIterable(Iterable<?> source) {
        ListStream stream = new ListStream();
        for (Object e : source) {
            stream.elements.add(e);
        }
        return stream;
    }

    /** `StreamSupport.stream(spliterator, parallel)`. */
    public static ListStream same(ListStream stream, boolean parallel) {
        return stream;
    }

    public static StreamBuilder builder() {
        return new StreamBuilder();
    }

    public static ListStream empty() {
        return new ListStream();
    }

    public static ListStream concat(ListStream a, ListStream b) {
        ListStream stream = new ListStream();
        stream.elements = a.toArrayList();
        for (Object e : b.toArrayList()) {
            stream.elements.add(e);
        }
        return stream;
    }

    private ListStream stage(int kind, Object function) {
        if (function == null) {
            throw new NullPointerException();
        }
        if (stages == kinds.length) {
            int[] moreKinds = new int[stages * 2];
            Object[] moreFunctions = new Object[stages * 2];
            for (int i = 0; i < stages; i++) {
                moreKinds[i] = kinds[i];
                moreFunctions[i] = functions[i];
            }
            kinds = moreKinds;
            functions = moreFunctions;
        }
        kinds[stages] = kind;
        functions[stages] = function;
        stages++;
        return this;
    }

    @SuppressWarnings("unchecked")
    public ListStream map(Function<Object, Object> mapper) {
        return stage(MAP, mapper);
    }

    public ListStream filter(Predicate<Object> predicate) {
        return stage(FILTER, predicate);
    }

    public ListStream peek(Consumer<Object> action) {
        return stage(PEEK, action);
    }

    public ListStream flatMap(Function<Object, Object> mapper) {
        return stage(FLAT_MAP, mapper);
    }

    /** What came so far, gathered, as the source of a new stream: `sorted` and `distinct`. */
    private ListStream gathered(ArrayList<Object> values) {
        ListStream stream = new ListStream();
        stream.elements = values;
        return stream;
    }

    public ListStream sorted(Comparator<Object> comparator) {
        ArrayList<Object> values = toArrayList();
        Lists.sort(values, comparator);
        return gathered(values);
    }

    /**
     * `limit(n)`: the first `n` of what came before.
     * shortcut: the stages before it run for every element, not only the first `n`; make it
     * lazy when a mod's earlier stage has effects past the limit.
     */
    public ListStream limit(long n) {
        if (n < 0) {
            throw new IllegalArgumentException(Long.toString(n));
        }
        ArrayList<Object> values = toArrayList();
        ArrayList<Object> kept = new ArrayList<>();
        for (int i = 0; i < values.size() && i < n; i++) {
            kept.add(values.get(i));
        }
        return gathered(kept);
    }

    public ListStream distinct() {
        ArrayList<Object> values = new ArrayList<>();
        HashSet<Object> seen = new HashSet<>();
        for (Object e : toArrayList()) {
            if (seen.add(e)) {
                values.add(e);
            }
        }
        return gathered(values);
    }

    /** Pushes `e` through the stages from `from`; `false` once the terminal wants no more. */
    @SuppressWarnings("unchecked")
    private boolean push(Object e, int from) {
        for (int i = from; i < stages; i++) {
            Object function = functions[i];
            switch (kinds[i]) {
                case MAP:
                    e = ((Function<Object, Object>) function).apply(e);
                    break;
                case FILTER:
                    if (!((Predicate<Object>) function).test(e)) {
                        return true;
                    }
                    break;
                case PEEK:
                    ((Consumer<Object>) function).accept(e);
                    break;
                default:
                    ListStream inner = (ListStream) ((Function<Object, Object>) function).apply(e);
                    if (inner != null) {
                        for (Object each : inner.toArrayList()) {
                            if (!push(each, i + 1)) {
                                return false;
                            }
                        }
                    }
                    return true;
            }
        }
        return sink(e);
    }

    @SuppressWarnings("unchecked")
    private boolean sink(Object e) {
        switch (mode) {
            case COLLECT:
                out.add(e);
                return true;
            case EACH:
                ((Consumer<Object>) action).accept(e);
                return true;
            case FIRST:
                found = e;
                hit = true;
                return false;
            case ANY:
                if (((Predicate<Object>) action).test(e)) {
                    hit = true;
                    return false;
                }
                return true;
            case ALL:
                if (!((Predicate<Object>) action).test(e)) {
                    hit = true;
                    return false;
                }
                return true;
            default:
                counted++;
                return true;
        }
    }

    private void run(int terminal, Object with) {
        mode = terminal;
        action = with;
        for (int i = 0; i < elements.size(); i++) {
            if (!push(elements.get(i), 0)) {
                return;
            }
        }
    }

    private ArrayList<Object> toArrayList() {
        out = new ArrayList<>();
        run(COLLECT, null);
        return out;
    }

    public List<Object> toList() {
        return toArrayList();
    }

    public Object[] toArray(IntFunction<Object[]> generator) {
        ArrayList<Object> values = toArrayList();
        Object[] array = generator.apply(values.size());
        for (int i = 0; i < array.length; i++) {
            array[i] = values.get(i);
        }
        return array;
    }

    /** `collect(collector)`, with one of the library's `Collectors` (`Gathered`). */
    public Object collect(Gathered collector) {
        return collector.gather(toArrayList());
    }

    /** `collect(supplier, accumulator, combiner)`: one container, given each element in order;
     *  the stream is sequential, so the combiner never runs, as the JDK's sequential one. */
    public Object collect(Supplier<Object> supplier, BiConsumer<Object, Object> accumulator,
            BiConsumer<Object, Object> combiner) {
        Object container = supplier.get();
        ArrayList<Object> values = toArrayList();
        for (int i = 0; i < values.size(); i++) {
            accumulator.accept(container, values.get(i));
        }
        return container;
    }

    public void forEach(Consumer<Object> action) {
        if (action == null) {
            throw new NullPointerException();
        }
        run(EACH, action);
    }

    public Optional<Object> findFirst() {
        run(FIRST, null);
        return hit ? Optional.of(found) : Optional.empty();
    }

    public Optional<Object> findAny() {
        return findFirst();
    }

    public boolean anyMatch(Predicate<Object> predicate) {
        run(ANY, predicate);
        return hit;
    }

    public boolean allMatch(Predicate<Object> predicate) {
        run(ALL, predicate);
        return !hit;
    }

    public boolean noneMatch(Predicate<Object> predicate) {
        return !anyMatch(predicate);
    }

    public java.util.Iterator<Object> iterator() {
        return toArrayList().iterator();
    }

    /** A sequential stream never combines. */
    public Object reduce(Object identity, java.util.function.BiFunction<Object, Object, Object> accumulator,
            java.util.function.BinaryOperator<Object> combiner) {
        Object result = identity;
        for (Object e : toArrayList()) {
            result = accumulator.apply(result, e);
        }
        return result;
    }

    public Object reduce(Object identity, java.util.function.BinaryOperator<Object> accumulator) {
        Object result = identity;
        for (Object e : toArrayList()) {
            result = accumulator.apply(result, e);
        }
        return result;
    }

    public Optional<Object> reduce(java.util.function.BinaryOperator<Object> accumulator) {
        ArrayList<Object> elements = toArrayList();
        if (elements.isEmpty()) {
            return Optional.empty();
        }
        Object result = elements.get(0);
        for (int i = 1; i < elements.size(); i++) {
            result = accumulator.apply(result, elements.get(i));
        }
        return Optional.of(result);
    }

    public long count() {
        run(COUNT, null);
        return counted;
    }

    public Optional<Object> min(Comparator<Object> comparator) {
        ArrayList<Object> values = toArrayList();
        if (values.isEmpty()) {
            return Optional.empty();
        }
        Object least = values.get(0);
        for (int i = 1; i < values.size(); i++) {
            if (comparator.compare(values.get(i), least) < 0) {
                least = values.get(i);
            }
        }
        return Optional.of(least);
    }

    /** As the JDK's `BinaryOperator.maxBy`: of equal elements, the first. */
    public Optional<Object> max(Comparator<Object> comparator) {
        ArrayList<Object> values = toArrayList();
        if (values.isEmpty()) {
            return Optional.empty();
        }
        Object greatest = values.get(0);
        for (int i = 1; i < values.size(); i++) {
            if (comparator.compare(greatest, values.get(i)) < 0) {
                greatest = values.get(i);
            }
        }
        return Optional.of(greatest);
    }

    public LongListStream mapToLong(java.util.function.ToLongFunction<Object> mapper) {
        ArrayList<Object> values = toArrayList();
        long[] longs = new long[values.size()];
        for (int i = 0; i < longs.length; i++) {
            longs[i] = mapper.applyAsLong(values.get(i));
        }
        return new LongListStream(longs);
    }

    public IntListStream mapToInt(ToIntFunction<Object> mapper) {
        ArrayList<Object> values = toArrayList();
        int[] ints = new int[values.size()];
        for (int i = 0; i < ints.length; i++) {
            ints[i] = mapper.applyAsInt(values.get(i));
        }
        return new IntListStream(ints);
    }
}
