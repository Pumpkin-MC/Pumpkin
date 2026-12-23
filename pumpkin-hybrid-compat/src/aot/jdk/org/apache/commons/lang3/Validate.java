/* Commons Lang's, compiled with Minecraft's own classes, which use it. */
package org.apache.commons.lang3;

public class Validate {
    public static void validState(boolean expression, String message, Object... values) {
        if (!expression) {
            throw new IllegalStateException(message);
        }
    }
}
