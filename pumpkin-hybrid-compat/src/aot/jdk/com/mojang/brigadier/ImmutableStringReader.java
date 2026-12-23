/* Brigadier's interface, the module's own so that `StringReader`, which implements it, is too. */
package com.mojang.brigadier;

public interface ImmutableStringReader {
    String getString();

    int getRemainingLength();

    int getTotalLength();

    int getCursor();

    String getRead();

    String getRemaining();

    boolean canRead(int length);

    boolean canRead();

    char peek();

    char peek(int offset);
}
