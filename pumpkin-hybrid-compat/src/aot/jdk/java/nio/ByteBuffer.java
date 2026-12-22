/*
 * `java.nio.ByteBuffer` as the general frontend models it: a big-endian heap buffer, what
 * DataFixerUpper's byte lists use. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 * shortcut: no views, marks, byte order; add them when a mod needs them.
 */
package java.nio;

public final class ByteBuffer {
    private final byte[] bytes;
    private int position;
    private int limit;

    private ByteBuffer(byte[] bytes) {
        this.bytes = bytes;
        this.limit = bytes.length;
    }

    public static ByteBuffer wrap(byte[] bytes) {
        return new ByteBuffer(bytes);
    }

    public static ByteBuffer allocate(int capacity) {
        return new ByteBuffer(new byte[capacity]);
    }

    public byte[] array() {
        return bytes;
    }

    public int capacity() {
        return bytes.length;
    }

    public int remaining() {
        return limit - position;
    }

    public boolean hasRemaining() {
        return position < limit;
    }

    private int checked(int index) {
        if (index < 0 || index >= limit) {
            throw new IndexOutOfBoundsException(Integer.toString(index));
        }
        return index;
    }

    public byte get(int index) {
        return bytes[checked(index)];
    }

    public byte get() {
        return bytes[checked(position++)];
    }

    public ByteBuffer clear() {
        position = 0;
        limit = bytes.length;
        return this;
    }

    /** The same bytes, with a position and limit of its own. */
    public ByteBuffer duplicate() {
        ByteBuffer copy = new ByteBuffer(bytes);
        copy.position = position;
        copy.limit = limit;
        return copy;
    }

    public ByteBuffer get(int index, byte[] into, int from, int count) {
        for (int i = 0; i < count; i++) {
            into[from + i] = bytes[checked(index + i)];
        }
        return this;
    }

    public ByteBuffer put(int index, byte value) {
        bytes[checked(index)] = value;
        return this;
    }

    public ByteBuffer put(byte value) {
        bytes[checked(position++)] = value;
        return this;
    }
}
