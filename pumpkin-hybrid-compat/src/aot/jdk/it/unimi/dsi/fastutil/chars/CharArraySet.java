/* See `CharSet`. Compiled into `library/`. */
package it.unimi.dsi.fastutil.chars;

import java.util.Set;

public final class CharArraySet implements CharSet {
    private final char[] values;
    private int size;

    public CharArraySet(Set<Character> from) {
        values = new char[from.size()];
        for (Character one : from) {
            values[size++] = one;
        }
    }

    @Override
    public boolean remove(char value) {
        for (int i = 0; i < size; i++) {
            if (values[i] == value) {
                values[i] = values[--size];
                return true;
            }
        }
        return false;
    }

    @Override
    public boolean isEmpty() {
        return size == 0;
    }
}
