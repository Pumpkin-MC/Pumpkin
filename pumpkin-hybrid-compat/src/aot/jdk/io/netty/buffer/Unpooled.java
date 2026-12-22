/* Netty's `Unpooled`: see `ByteBuf`. */
package io.netty.buffer;

public final class Unpooled {
    private Unpooled() {}

    public static ByteBuf buffer() {
        return new ByteBuf(new byte[256], 0);
    }

    public static ByteBuf buffer(int capacity) {
        return new ByteBuf(new byte[capacity], 0);
    }

    /** shortcut: the buffer writes to the array until it outgrows it, as Netty's. */
    public static ByteBuf wrappedBuffer(byte[] bytes) {
        return new ByteBuf(bytes, bytes.length);
    }
}
