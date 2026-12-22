/* fastutil's `DoubleLists`. shortcut: `unmodifiable` gives the list itself; wrap it when a mod adds to one. Compiled into `library/`. */
package it.unimi.dsi.fastutil.doubles;

public final class DoubleLists {
    private DoubleLists() {}

    public static DoubleList unmodifiable(DoubleList list) {
        return list;
    }
}
