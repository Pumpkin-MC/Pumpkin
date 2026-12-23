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
import java.util.ListIterator;
import java.util.Map;
import java.util.NoSuchElementException;
import java.util.Objects;
import java.util.Random;
import java.util.Set;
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
        if (a instanceof Short s) {
            return s - (Short) b;
        }
        if (a instanceof Byte n) {
            return n - (Byte) b;
        }
        if (a instanceof Double d) {
            return Double.compare(d, (Double) b);
        }
        if (a instanceof Float f) {
            return Float.compare(f, (Float) b);
        }
        if (a instanceof Boolean z) {
            boolean x = z, y = (Boolean) b;
            return x == y ? 0 : x ? 1 : -1;
        }
        if (a instanceof Character c) {
            return c - (Character) b;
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

    /** `list.subList(from, to).clear()`: the later elements move down. */
    /** Kotlin's `buildList`. shortcut: what it builds stays writable; refuse writes if a mod relies on that. */
    public static List<Object> createListBuilder() {
        return new ArrayList<>();
    }

    public static List<Object> createListBuilder(int capacity) {
        return new ArrayList<>(capacity);
    }

    public static List<Object> build(List<Object> builder) {
        return builder;
    }

    public static void removeRange(List<Object> list, int from, int to) {
        int size = list.size();
        if (from < 0 || to > size) {
            throw new IndexOutOfBoundsException();
        }
        if (from > to) {
            throw new IllegalArgumentException();
        }
        for (int i = to; i < size; i++) {
            list.set(from + i - to, list.get(i));
        }
        for (int i = size - 1; i >= size - (to - from); i--) {
            list.remove(i);
        }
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
        return remove(target, c, true);
    }

    /** `Collection.retainAll(c)`: every element `c` lacks goes. */
    public static boolean retainAll(Collection<?> target, Collection<?> c) {
        return remove(target, c, false);
    }

    private static boolean remove(Collection<?> target, Collection<?> c, boolean contained) {
        java.util.Objects.requireNonNull(c);
        boolean modified = false;
        java.util.Iterator<?> it = target.iterator();
        while (it.hasNext()) {
            if (c.contains(it.next()) == contained) {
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

    /** `first.thenComparingInt(key)`. */
    public static Comparator<Object> thenComparingInt(Comparator<Object> first, ToIntFunction<Object> key) {
        return thenComparing(first, comparingInt(key));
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

    public static java.util.function.UnaryOperator<Object> identity() {
        return value -> value;
    }

    public static java.util.function.Function<Object, Object> andThen(
            java.util.function.Function<Object, Object> first, java.util.function.Function<Object, Object> next) {
        Objects.requireNonNull(next);
        return value -> next.apply(first.apply(value));
    }

    public static java.util.function.Function<Object, Object> compose(
            java.util.function.Function<Object, Object> last, java.util.function.Function<Object, Object> before) {
        Objects.requireNonNull(before);
        return value -> last.apply(before.apply(value));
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

    /** `List.add(int, E)`: insert `element` at `index`, shifting elements right. */
    public static void addAt(List<Object> list, int index, Object element) {
        Objects.requireNonNull(list);
        int size = list.size();
        if (index < 0 || index > size) {
            throw new IndexOutOfBoundsException();
        }
        list.add(element);
        for (int i = size; i > index; i--) {
            list.set(i, list.get(i - 1));
        }
        list.set(index, element);
    }

    /** `List.removeLast()`: remove and return the last element, or throw `NoSuchElementException`. */
    public static Object removeLast(List<Object> list) {
        Objects.requireNonNull(list);
        int size = list.size();
        if (size == 0) {
            throw new java.util.NoSuchElementException();
        }
        return list.remove(size - 1);
    }

    /** `Collection.containsAll(Collection<?>)`. */
    public static boolean containsAll(Collection<?> c, Collection<?> other) {
        Objects.requireNonNull(c);
        Objects.requireNonNull(other);
        for (Object element : other) {
            if (!c.contains(element)) {
                return false;
            }
        }
        return true;
    }

    /** `ArrayList.trimToSize()`: no-op on dynamic list backing. */
    public static void noop(ArrayList<?> list) {
        Objects.requireNonNull(list);
    }

    /** `ArrayList.ensureCapacity(int)`: no-op on dynamic list backing. */
    public static void noopCapacity(ArrayList<?> list, int minCapacity) {
        Objects.requireNonNull(list);
    }

    public static ListIterator<Object> listIterator(List<Object> list) {
        return listIterator(list, 0);
    }

    public static ListIterator<Object> listIterator(List<Object> list, int index) {
        Objects.requireNonNull(list);
        if (index < 0 || index > list.size()) {
            throw new IndexOutOfBoundsException();
        }
        return new ListCursor(list, index);
    }

    private static final class ListCursor implements ListIterator<Object> {
        private final List<Object> list;
        private int cursor;
        private int lastRet = -1;

        ListCursor(List<Object> list, int cursor) {
            this.list = list;
            this.cursor = cursor;
        }

        public boolean hasNext() {
            return cursor < list.size();
        }

        public Object next() {
            if (cursor >= list.size()) {
                throw new NoSuchElementException();
            }
            lastRet = cursor;
            return list.get(cursor++);
        }

        public boolean hasPrevious() {
            return cursor > 0;
        }

        public Object previous() {
            if (cursor <= 0) {
                throw new NoSuchElementException();
            }
            cursor--;
            lastRet = cursor;
            return list.get(cursor);
        }

        public int nextIndex() {
            return cursor;
        }

        public int previousIndex() {
            return cursor - 1;
        }

        public void remove() {
            if (lastRet < 0) {
                throw new IllegalStateException();
            }
            list.remove(lastRet);
            if (lastRet < cursor) {
                cursor--;
            }
            lastRet = -1;
        }

        public void set(Object e) {
            if (lastRet < 0) {
                throw new IllegalStateException();
            }
            list.set(lastRet, e);
        }

        public void add(Object e) {
            Lists.addAt(list, cursor, e);
            cursor++;
            lastRet = -1;
        }
    }

    public static boolean listEquals(List<?> a, Object b) {
        if (a == b) {
            return true;
        }
        if (!(b instanceof List<?> other) || a.size() != other.size()) {
            return false;
        }
        for (int i = 0, n = a.size(); i < n; i++) {
            if (!Objects.equals(a.get(i), other.get(i))) {
                return false;
            }
        }
        return true;
    }

    public static int listHashCode(List<?> a) {
        int h = 1;
        for (int i = 0, n = a.size(); i < n; i++) {
            Object e = a.get(i);
            h = 31 * h + (e == null ? 0 : e.hashCode());
        }
        return h;
    }

    public static boolean setEquals(Set<?> a, Object b) {
        if (a == b) {
            return true;
        }
        if (!(b instanceof Set<?> other) || a.size() != other.size()) {
            return false;
        }
        try {
            for (Object e : a) {
                if (!other.contains(e)) {
                    return false;
                }
            }
            return true;
        } catch (ClassCastException | NullPointerException unused) {
            return false;
        }
    }

    public static int setHashCode(Set<?> a) {
        int h = 0;
        for (Object e : a) {
            if (e != null) {
                h += e.hashCode();
            }
        }
        return h;
    }

    public static boolean mapEquals(Map<?, ?> a, Object b) {
        if (a == b) {
            return true;
        }
        if (!(b instanceof Map<?, ?> other) || a.size() != other.size()) {
            return false;
        }
        try {
            for (Map.Entry<?, ?> entry : a.entrySet()) {
                Object k = entry.getKey();
                Object v = entry.getValue();
                if (v == null) {
                    if (other.get(k) != null || !other.containsKey(k)) {
                        return false;
                    }
                } else if (!v.equals(other.get(k))) {
                    return false;
                }
            }
            return true;
        } catch (ClassCastException | NullPointerException unused) {
            return false;
        }
    }

    public static int mapHashCode(Map<?, ?> a) {
        int h = 0;
        for (Map.Entry<?, ?> entry : a.entrySet()) {
            Object k = entry.getKey();
            Object v = entry.getValue();
            h += (k == null ? 0 : k.hashCode()) ^ (v == null ? 0 : v.hashCode());
        }
        return h;
    }

    public static boolean entryEquals(Map.Entry<?, ?> a, Object b) {
        if (a == b) {
            return true;
        }
        if (!(b instanceof Map.Entry<?, ?> other)) {
            return false;
        }
        return Objects.equals(a.getKey(), other.getKey())
                && Objects.equals(a.getValue(), other.getValue());
    }

    public static int entryHashCode(Map.Entry<?, ?> a) {
        Object k = a.getKey();
        Object v = a.getValue();
        return (k == null ? 0 : k.hashCode()) ^ (v == null ? 0 : v.hashCode());
    }
}
