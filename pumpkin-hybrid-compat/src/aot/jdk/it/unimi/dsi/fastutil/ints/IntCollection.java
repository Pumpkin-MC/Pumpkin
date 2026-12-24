/*
 * fastutil's `IntCollection` as Minecraft's recipe book counts ingredients with it. Compiled into
 * `library/`.
 */
package it.unimi.dsi.fastutil.ints;

public interface IntCollection {
    boolean add(int value);

    boolean addAll(IntCollection added);

    IntIterator iterator();

    int[] toIntArray();

    int size();

    boolean isEmpty();
}
