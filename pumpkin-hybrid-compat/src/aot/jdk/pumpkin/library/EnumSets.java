/*
 * `java.util.EnumSet` of an enum of the JAR as the frontend makes it (`mixins::enum_sets`): a
 * `LinkedHashSet` of the constants in ordinal order, the order an `EnumSet` iterates in.
 * shortcut: a constant added later goes last, not in ordinal order; sort on add when a mod
 * iterates a set it grew. Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/EnumSets.java
 */
package pumpkin.library;

import java.util.LinkedHashSet;
import java.util.Set;

public final class EnumSets {
    private EnumSets() {}

    /** `allOf(E.class)`: `E.values()`, already in ordinal order. */
    public static Set<Object> allOf(Object[] values) {
        LinkedHashSet<Object> set = new LinkedHashSet<>();
        for (Object value : values) {
            set.add(value);
        }
        return set;
    }

    public static Set<Object> noneOf(Class<?> type) {
        return new LinkedHashSet<>();
    }

    public static Set<Object> of(Enum<?> first) {
        return sorted(new Enum<?>[] {first});
    }

    public static Set<Object> of(Enum<?> first, Enum<?> second) {
        return sorted(new Enum<?>[] {first, second});
    }

    public static Set<Object> of(Enum<?> first, Enum<?> second, Enum<?> third) {
        return sorted(new Enum<?>[] {first, second, third});
    }

    public static Set<Object> of(Enum<?> first, Enum<?> second, Enum<?> third, Enum<?> fourth) {
        return sorted(new Enum<?>[] {first, second, third, fourth});
    }

    public static Set<Object> of(Enum<?> first, Enum<?> second, Enum<?> third, Enum<?> fourth, Enum<?> fifth) {
        return sorted(new Enum<?>[] {first, second, third, fourth, fifth});
    }

    public static Set<Object> of(Enum<?> first, Enum<?>[] rest) {
        Enum<?>[] all = new Enum<?>[rest.length + 1];
        all[0] = first;
        for (int i = 0; i < rest.length; i++) {
            all[i + 1] = rest[i];
        }
        return sorted(all);
    }

    /** The constants in ordinal order, each once. */
    private static Set<Object> sorted(Enum<?>[] constants) {
        for (int i = 1; i < constants.length; i++) {
            Enum<?> moved = constants[i];
            int j = i - 1;
            while (j >= 0 && constants[j].ordinal() > moved.ordinal()) {
                constants[j + 1] = constants[j];
                j--;
            }
            constants[j + 1] = moved;
        }
        LinkedHashSet<Object> set = new LinkedHashSet<>();
        for (Enum<?> constant : constants) {
            set.add(constant);
        }
        return set;
    }
}
