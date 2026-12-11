/*
 * Collection methods the frontend's lists and sets lack, as the JDK's: a call to `addAll`,
 * `removeIf`, `sort`, `Collections.swap`, `Comparator.comparingInt`, `comparingDouble`, `naturalOrder`, `reverseOrder`, `reversed` or `thenComparing`, the copying
 * `ArrayList` constructor, or `Collections.shuffle`, becomes a call to the method here.
 */
package pumpkin.library;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Comparator;
import java.util.List;
import java.util.Objects;
import java.util.Random;
import java.util.function.Predicate;
import java.util.function.ToDoubleFunction;
import java.util.function.ToIntFunction;

public final class Lists {
    private Lists() {}

    /** `new ArrayList<>(c)`: the elements in `c`'s order. */
    public static void init(ArrayList<Object> list, Collection<?> c) {
        for (Object e : c) {
            list.add(e);
        }
    }

    /** `Iterable.forEach`, the default: each element in iteration order. */
    /** `Comparator.comparing(keyExtractor)`: the natural order of the keys. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    public static Comparator<Object> comparing(java.util.function.Function<Object, Object> keyExtractor) {
        Objects.requireNonNull(keyExtractor);
        return (c1, c2) -> compareNatural(keyExtractor.apply(c1), keyExtractor.apply(c2));
    }

    /** `a.compareTo(b)` in natural order: strings and boxes as the JDK compares them. */
    @SuppressWarnings({"unchecked", "rawtypes"})
    static int compareNatural(Object a, Object b) {
        if (a instanceof String s) {
            return s.compareTo((String) b);
        }
        if (a instanceof Integer i) {
            return Integer.compare(i, (Integer) b);
        }
        if (a instanceof Long l) {
            return Long.compare(l, (Long) b);
        }
        if (a instanceof Double d) {
            return Double.compare(d, (Double) b);
        }
        if (a instanceof Float f) {
            return Float.compare(f, (Float) b);
        }
        if (a instanceof Boolean z) {
            return Boolean.compare(z, (Boolean) b);
        }
        if (a instanceof Character c) {
            return Character.compare(c, (Character) b);
        }
        return ((Comparable) a).compareTo(b);
    }

    /** `Collection.removeIf`, as the interface writes it: through the iterator's `remove`. */
    public static boolean removeIfAny(Collection<?> c, java.util.function.Predicate<Object> filter) {
        Objects.requireNonNull(filter);
        boolean removed = false;
        java.util.Iterator<?> each = c.iterator();
        while (each.hasNext()) {
            if (filter.test(each.next())) {
                each.remove();
                removed = true;
            }
        }
        return removed;
    }

    /** `List.copyOf`: an unmodifiable copy that refuses null elements, as `List.of`. */
    public static List<Object> copyOf(Collection<?> c) {
        Object[] elements = new Object[c.size()];
        int i = 0;
        for (Object e : c) {
            elements[i++] = e;
        }
        return List.of(elements);
    }

    /**
     * `Collections.singletonList`: one element, `null` allowed, of a fixed size.
     * shortcut: `set` replaces it, where the JDK's throws; model it when a mod sets one.
     */
    public static List<Object> singletonList(Object element) {
        return java.util.Arrays.asList(new Object[] {element});
    }

    public static void forEach(Iterable<?> it, java.util.function.Consumer<Object> action) {
        Objects.requireNonNull(action);
        for (Object element : it) {
            action.accept(element);
        }
    }

    /** `toArray()`: the elements in iteration order. */
    public static Object[] toArray(Collection<?> c) {
        Object[] out = new Object[c.size()];
        int at = 0;
        for (Object element : c) {
            out[at++] = element;
        }
        return out;
    }

    /**
     * `toArray(T[])`, as the JDK's collections: into `a` when it is long enough, with `null`
     * after the last element, else into a copy of `a`'s type of the collection's size.
     */
    public static Object[] toArray(Collection<?> c, Object[] a) {
        int size = c.size();
        Object[] out = a.length >= size ? a : java.util.Arrays.copyOf(a, size);
        int at = 0;
        for (Object element : c) {
            out[at++] = element;
        }
        if (out.length > size) {
            out[size] = null;
        }
        return out;
    }

    /** `addAll`: each element of a copy of `other`, so a collection may add itself. */
    public static boolean addAll(Collection<Object> c, Collection<?> other) {
        ArrayList<Object> copy = new ArrayList<>();
        for (Object e : other) {
            copy.add(e);
        }
        boolean modified = false;
        for (int i = 0; i < copy.size(); i++) {
            if (c.add(copy.get(i))) {
                modified = true;
            }
        }
        return modified;
    }

    /** `ArrayList.removeIf`: the filter sees every element in order, then the rest stay. */
    public static boolean removeIf(List<Object> list, Predicate<Object> filter) {
        Objects.requireNonNull(filter);
        int size = list.size();
        boolean[] removed = new boolean[size];
        boolean any = false;
        for (int i = 0; i < size; i++) {
            if (filter.test(list.get(i))) {
                removed[i] = true;
                any = true;
            }
        }
        if (any) {
            ArrayList<Object> kept = new ArrayList<>();
            for (int i = 0; i < size; i++) {
                if (!removed[i]) {
                    kept.add(list.get(i));
                }
            }
            list.clear();
            for (int i = 0; i < kept.size(); i++) {
                list.add(kept.get(i));
            }
        }
        return any;
    }

    /** `List.sort`: stable, as the JDK's merge sort, so equal elements keep their order. */
    public static void sort(List<Object> list, Comparator<Object> comparator) {
        // shortcut: no natural order; add `Comparable` when a mod sorts with a null comparator.
        if (comparator == null) {
            throw new UnsupportedOperationException();
        }
        int size = list.size();
        Object[] a = new Object[size];
        for (int i = 0; i < size; i++) {
            a[i] = list.get(i);
        }
        Object[] work = new Object[size];
        for (int width = 1; width < size; width *= 2) {
            for (int from = 0; from < size - width; from += 2 * width) {
                int middle = from + width, to = Math.min(from + 2 * width, size);
                int i = from, j = middle, k = from;
                while (i < middle && j < to) {
                    work[k++] = comparator.compare(a[j], a[i]) < 0 ? a[j++] : a[i++];
                }
                while (i < middle) {
                    work[k++] = a[i++];
                }
                while (j < to) {
                    work[k++] = a[j++];
                }
                for (k = from; k < to; k++) {
                    a[k] = work[k];
                }
            }
        }
        for (int i = 0; i < size; i++) {
            list.set(i, a[i]);
        }
    }

    /** `Collections.swap`. */
    public static void swap(List<Object> list, int i, int j) {
        list.set(i, list.set(j, list.get(i)));
    }

    /** `Collections.shuffle(list)`'s own random, made on first use as the JDK's. */
    private static Random shuffler;

    /** `Collections.shuffle(list)`: as with a random of its own. */
    public static void shuffle(List<Object> list) {
        if (shuffler == null) {
            shuffler = new Random();
        }
        shuffle(list, shuffler);
    }

    /** `Collections.shuffle(list, rnd)`: the JDK's swaps from the end, one `nextInt` each. */
    public static void shuffle(List<Object> list, Random rnd) {
        for (int i = list.size(); i > 1; i--) {
            swap(list, i - 1, rnd.nextInt(i));
        }
    }

    /**
     * `EnumSet.allOf(E.class)` of an enum of the JAR, as `E.values()`: the module's list of its
     * constants in ordinal order, which `EnumSet`'s calls use as a `Collection`.
     */
    public static List<Object> ofArray(Object[] elements) {
        List<Object> list = new ArrayList<>();
        for (Object element : elements) {
            list.add(element);
        }
        return list;
    }

    /** `Collection.removeAll(c)`: every element `c` contains goes, through the iterator. */
    public static boolean removeAll(Collection<?> target, Collection<?> c) {
        java.util.Objects.requireNonNull(c);
        boolean modified = false;
        java.util.Iterator<?> it = target.iterator();
        while (it.hasNext()) {
            if (c.contains(it.next())) {
                it.remove();
                modified = true;
            }
        }
        return modified;
    }

    /** `Comparator.reversed`: the comparator's order backwards. */
    public static Comparator<Object> reversed(Comparator<Object> comparator) {
        return (a, b) -> comparator.compare(b, a);
    }

    /** `Comparator.comparingInt`: by the keys, compared as `Integer.compare`. */
    public static Comparator<Object> comparingInt(ToIntFunction<Object> key) {
        Objects.requireNonNull(key);
        return (a, b) -> Integer.compare(key.applyAsInt(a), key.applyAsInt(b));
    }

    /** `first.thenComparing(then)`: `then` decides where `first` finds a tie. */
    public static Comparator<Object> thenComparing(Comparator<Object> first, Comparator<Object> then) {
        Objects.requireNonNull(then);
        return (a, b) -> {
            int order = first.compare(a, b);
            return order != 0 ? order : then.compare(a, b);
        };
    }

    /**
     * `first.and(second)`: short-circuiting conjunction.
     * shortcut: a `null` receiver is treated as an always-true host default predicate (e.g.
     * Brigadier's `ArgumentBuilder.getRequirement()`).
     */
    public static Predicate<Object> andPredicate(Predicate<Object> first, Predicate<Object> second) {
        Objects.requireNonNull(second);
        if (first == null) {
            return second;
        }
        return value -> first.test(value) && second.test(value);
    }

    /** `first.or(second)`: short-circuiting disjunction. */
    public static Predicate<Object> orPredicate(Predicate<Object> first, Predicate<Object> second) {
        Objects.requireNonNull(second);
        if (first == null) {
            return value -> true;
        }
        return value -> first.test(value) || second.test(value);
    }

    /** `predicate.negate()`: logical negation. */
    public static Predicate<Object> negatePredicate(Predicate<Object> predicate) {
        if (predicate == null) {
            return value -> false;
        }
        return value -> !predicate.test(value);
    }

    /** `Comparator.naturalOrder()`: the elements' own `compareTo`, refusing `null`. */
    public static Comparator<Object> naturalOrder() {
        return (a, b) -> natural(Objects.requireNonNull(a), Objects.requireNonNull(b));
    }

    /** `Comparator.reverseOrder()` and `Collections.reverseOrder()`: the natural order turned round. */
    public static Comparator<Object> reverseOrder() {
        return (a, b) -> natural(Objects.requireNonNull(b), Objects.requireNonNull(a));
    }

    /**
     * `a.compareTo(b)`: the boxes and strings by their values, as their own `compareTo` (the
     * frontend models them, with no `compareTo` of their own to call through `Comparable`), and
     * any other object through its class's `compareTo`.
     */
    @SuppressWarnings("unchecked")
    static int natural(Object a, Object b) {
        if (a instanceof String && b instanceof String) {
            return ((String) a).compareTo((String) b);
        }
        if (a instanceof Integer && b instanceof Integer) {
            return Integer.compare((Integer) a, (Integer) b);
        }
        if (a instanceof Long && b instanceof Long) {
            return Long.compare((Long) a, (Long) b);
        }
        if (a instanceof Double && b instanceof Double) {
            return Double.compare((Double) a, (Double) b);
        }
        if (a instanceof Float && b instanceof Float) {
            return Float.compare((Float) a, (Float) b);
        }
        if (a instanceof Short && b instanceof Short) {
            return (Short) a - (Short) b;
        }
        if (a instanceof Byte && b instanceof Byte) {
            return (Byte) a - (Byte) b;
        }
        if (a instanceof Character && b instanceof Character) {
            return (Character) a - (Character) b;
        }
        if (a instanceof Boolean && b instanceof Boolean) {
            return Boolean.compare((Boolean) a, (Boolean) b);
        }
        return ((Comparable<Object>) a).compareTo(b);
    }

    /** `Comparator.comparingDouble`: by the keys, compared as `Double.compare`. */
    public static Comparator<Object> comparingDouble(ToDoubleFunction<Object> key) {
        Objects.requireNonNull(key);
        return (a, b) -> Double.compare(key.applyAsDouble(a), key.applyAsDouble(b));
    }
}
