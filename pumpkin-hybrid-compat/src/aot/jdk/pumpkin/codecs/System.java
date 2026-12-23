/* `System.arraycopy` between arrays of objects or of bytes, the ones Minecraft and the mods copy. */
package pumpkin.codecs;

public final class System {
    private System() {}

    // shortcut: no other primitive arrays; add each kind when something copies one.
    public static void arraycopy(Object from, int at, Object to, int into, int length) {
        if (from == null || to == null) {
            throw new NullPointerException();
        }
        boolean backwards = from == to && at < into;
        if (from instanceof Object[]) {
            Object[] source = (Object[]) from;
            Object[] target = (Object[]) to;
            check(at, into, length, source.length, target.length);
            for (int i = 0; i < length; i++) {
                int step = backwards ? length - 1 - i : i;
                target[into + step] = source[at + step];
            }
        } else {
            byte[] source = (byte[]) from;
            byte[] target = (byte[]) to;
            check(at, into, length, source.length, target.length);
            for (int i = 0; i < length; i++) {
                int step = backwards ? length - 1 - i : i;
                target[into + step] = source[at + step];
            }
        }
    }

    private static void check(int at, int into, int length, int source, int target) {
        if (at < 0 || into < 0 || length < 0 || at + length > source || into + length > target) {
            throw new ArrayIndexOutOfBoundsException();
        }
    }
}
