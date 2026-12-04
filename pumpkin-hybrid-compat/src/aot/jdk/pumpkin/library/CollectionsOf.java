/*
 * `java.util.Collections`' helpers the frontend rewrites to (`mixins::library_calls`):
 * `singleton`, `singletonMap`, `unmodifiableCollection`, `reverse`, `sort` and `addAll`.
 * shortcut: the singletons and the unmodifiable view can be changed; model the immutable views
 * when a method changes one. Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/{CollectionsOf,Lists}.java
 */
package pumpkin.library;

import java.util.Collection;
import java.util.Comparator;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

public final class CollectionsOf {
    private CollectionsOf() {}

    public static Set<Object> singleton(Object element) {
        Set<Object> set = new LinkedHashSet<>();
        set.add(element);
        return set;
    }

    public static Map<Object, Object> singletonMap(Object key, Object value) {
        Map<Object, Object> map = new LinkedHashMap<>();
        map.put(key, value);
        return map;
    }

    public static Collection<Object> unmodifiableCollection(Collection<Object> collection) {
        return collection;
    }

    public static void reverse(List<Object> list) {
        for (int i = 0, j = list.size() - 1; i < j; i++, j--) {
            Object swapped = list.get(i);
            list.set(i, list.get(j));
            list.set(j, swapped);
        }
    }

    /** `Collections.sort`: stable, by the natural order without a comparator. */
    public static void sort(List<Object> list) {
        Lists.sort(list, Lists.naturalOrder());
    }

    public static void sort(List<Object> list, Comparator<Object> comparator) {
        Lists.sort(list, comparator == null ? Lists.naturalOrder() : comparator);
    }

    public static boolean addAll(Collection<Object> collection, Object[] elements) {
        boolean changed = false;
        for (Object element : elements) {
            changed |= collection.add(element);
        }
        return changed;
    }
}
