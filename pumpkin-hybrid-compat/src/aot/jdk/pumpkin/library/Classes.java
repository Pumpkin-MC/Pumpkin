/*
 * The general frontend's `Class.cast` and `Class.isInstance`: calls to them in a mod's
 * classes become calls to these. `isInstance`'s body is the frontend's
 * (`mixins::class_casts`): it compares the class with each class literal of the JARs and
 * tests that class; any other class is unsupported.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/Classes.java
 */
package pumpkin.library;

public final class Classes {
    private Classes() {}

    public static boolean isInstance(Class<?> type, Object value) {
        return unknown(type, value);
    }

    public static Object cast(Class<?> type, Object value) {
        if (value != null && !isInstance(type, value)) {
            throw new ClassCastException(
                    "Cannot cast " + value.getClass().getName() + " to " + type.getName());
        }
        return value;
    }

    /**
     * `Class.forName(name)`: no class is found by name, as a plugin's check for another
     * server's classes (Folia's) expects here.
     * shortcut: a JAR that loads its own classes by name gets the exception too; look them up
     * when one does.
     */
    public static Class<?> forName(String name) throws ClassNotFoundException {
        throw new ClassNotFoundException(name);
    }

    /** `Class.getPackage().getName()`: the class's name up to its last dot. */
    public static String packageOf(String className) {
        int dot = className.lastIndexOf('.');
        return dot < 0 ? "" : className.substring(0, dot);
    }

    /** `new String(bytes)`, decoded as UTF-8, the server's default charset. */
    public static String fromBytes(byte[] bytes) {
        StringBuilder out = new StringBuilder(bytes.length);
        int i = 0;
        while (i < bytes.length) {
            int b = bytes[i] & 0xff;
            int extra = b < 0x80 ? 0 : b >= 0xf0 ? 3 : b >= 0xe0 ? 2 : b >= 0xc0 ? 1 : -1;
            if (extra < 0 || i + extra >= bytes.length + (extra == 0 ? 1 : 0) && extra > 0) {
                out.append('\ufffd');
                i++;
                continue;
            }
            int code = extra == 0 ? b : b & (0x3f >> extra);
            for (int k = 1; k <= extra; k++) {
                code = (code << 6) | (bytes[i + k] & 0x3f);
            }
            if (code >= 0x10000) {
                code -= 0x10000;
                out.append((char) (0xd800 + (code >> 10)));
                out.append((char) (0xdc00 + (code & 0x3ff)));
            } else {
                out.append((char) code);
            }
            i += extra + 1;
        }
        return out.toString();
    }

    /** `new String(chars)` and `new String(chars, offset, count)`. */
    public static String fromChars(char[] chars) {
        if (chars == null) {
            throw new NullPointerException();
        }
        return fromCharsRange(chars, 0, chars.length);
    }

    public static String fromCharsRange(char[] chars, int offset, int count) {
        if (chars == null) {
            throw new NullPointerException();
        }
        if (offset < 0 || count < 0 || offset > chars.length - count) {
            throw new IndexOutOfBoundsException();
        }
        StringBuilder out = new StringBuilder(count);
        for (int i = 0; i < count; i++) {
            out.append(chars[offset + i]);
        }
        return out.toString();
    }

    /** A class with no literal in the JARs: no body, so unsupported. */
    private static native boolean unknown(Class<?> type, Object value);

    /** `type.getConstructor(parameters)`: the class stands for its constructor. */
    public static Class<?> constructor(Class<?> type, Class<?>[] parameters) {
        return type;
    }

    public static Object newNoArg(Class<?> type) {
        return unknownNew(type);
    }

    private static native Object unknownNew(Class<?> type);
}
