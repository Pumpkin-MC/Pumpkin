/* Commons Lang's, compiled with Minecraft's own classes, which use it. */
package org.apache.commons.lang3;

public class ObjectUtils {
    public static boolean notEqual(Object a, Object b) {
        return !java.util.Objects.equals(a, b);
    }
}
