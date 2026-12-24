/* fastutil's `CharSet` as far as a shaped recipe's pattern uses it. Compiled into `library/`. */
package it.unimi.dsi.fastutil.chars;

public interface CharSet {
    boolean remove(char value);

    boolean isEmpty();
}
