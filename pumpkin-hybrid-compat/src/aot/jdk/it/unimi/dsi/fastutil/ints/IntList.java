/*
 * fastutil's `IntList` as far as a menu's data slots and the recipe book use it. Compiled into
 * `library/`.
 */
package it.unimi.dsi.fastutil.ints;

public interface IntList extends IntCollection {
    int getInt(int index);

    Integer get(int index);

    int set(int index, int value);

    int removeInt(int index);

    boolean contains(int value);

    void clear();

    @Override
    IntListIterator iterator();
}
