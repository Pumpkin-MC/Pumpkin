/* What JOML, taken from the 1.21.1 server (`remap::official`), asks of its own internals, with
 * its default options: no Unsafe, no fast sine, no `fma`. */
package org.joml;

import java.text.NumberFormat;

public final class Options {
    public static final boolean NO_UNSAFE = true;
    public static final boolean FASTMATH = false;
    public static final boolean SIN_LOOKUP = false;
    public static final int SIN_LOOKUP_BITS = 14;
    public static final NumberFormat NUMBER_FORMAT = null;

    private Options() {}
}
