/*
 * fastutil's `IntList` as far as a menu's data slots use it. Compiled into `library/`.
 */
package it.unimi.dsi.fastutil.ints;

public interface IntList {
    boolean add(int value);

    int getInt(int index);

    int set(int index, int value);

    int size();
}
