/* `NonNullList`'s methods: the host makes one as the module's own list. See `HostCodec`. */
package pumpkin.codecs;

import java.util.ArrayList;
import java.util.Collection;
import java.util.Iterator;
import java.util.List;
import java.util.function.UnaryOperator;
import java.util.stream.Stream;

@SuppressWarnings({"unchecked", "rawtypes"})
public final class NonNullList {
    private NonNullList() {}

    private static List<Object> of(Object list) {
        return (List<Object>) list;
    }

    public static net.minecraft.core.NonNullList of(Object fallback, Object[] elements) {
        // Of the host's making: no cast gives the module's list that class.
        net.minecraft.core.NonNullList list = net.minecraft.core.NonNullList.create();
        for (Object element : elements) {
            of(list).add(element);
        }
        return list;
    }

    public static Object get(net.minecraft.core.NonNullList list, int index) {
        return of(list).get(index);
    }

    public static Object set(net.minecraft.core.NonNullList list, int index, Object value) {
        return of(list).set(index, java.util.Objects.requireNonNull(value));
    }

    public static int size(net.minecraft.core.NonNullList list) {
        return of(list).size();
    }

    public static boolean isEmpty(net.minecraft.core.NonNullList list) {
        return of(list).isEmpty();
    }

    public static Iterator iterator(net.minecraft.core.NonNullList list) {
        return of(list).iterator();
    }

    public static Stream stream(net.minecraft.core.NonNullList list) {
        return of(list).stream();
    }

    public static List subList(net.minecraft.core.NonNullList list, int from, int to) {
        return of(list).subList(from, to);
    }

    public static boolean add(net.minecraft.core.NonNullList list, Object value) {
        return of(list).add(java.util.Objects.requireNonNull(value));
    }

    public static boolean addAll(net.minecraft.core.NonNullList list, Collection added) {
        return of(list).addAll(added);
    }

    public static void replaceAll(net.minecraft.core.NonNullList list, UnaryOperator by) {
        List<Object> all = of(list);
        for (int i = 0; i < all.size(); i++) {
            all.set(i, by.apply(all.get(i)));
        }
    }

    // shortcut: a list with a fixed size goes empty instead of back to its default; keep the
    // default when a mod clears one of its own containers.
    public static void clear(net.minecraft.core.NonNullList list) {
        of(list).clear();
    }
}
