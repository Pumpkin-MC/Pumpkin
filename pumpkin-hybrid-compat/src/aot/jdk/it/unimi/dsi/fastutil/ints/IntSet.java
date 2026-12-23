/* What Minecraft's own classes use of fastutil's, compiled with the mod. Compiled into `library/`. */
package it.unimi.dsi.fastutil.ints;

public interface IntSet {
    boolean add(int value);

    boolean contains(int value);

    boolean remove(int value);

    void clear();

    int size();

    boolean isEmpty();
}
