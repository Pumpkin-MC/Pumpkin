/* fastutil's `Int2IntMap` as Minecraft's recipe book uses it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.ints;

public interface Int2IntMap {
    /** 0 for a key without a value. */
    int get(int key);

    int put(int key, int value);

    void clear();
}
