/*
 * Netty's `ByteBuf` as the general frontend models it for an older version's own network
 * buffers (`FriendlyByteBuf`): a growing big-endian heap buffer, never shared or counted.
 * Compiled into `codecs/` with `pumpkin.codecs` (see `HostCodec`).
 * shortcut: no slices, views, little-endian or channel moves; add them when a mod needs them.
 */
package io.netty.buffer;

public class ByteBuf {
    private byte[] bytes;
    private int reader;
    private int writer;

    protected ByteBuf() {
        this(new byte[0], 0);
    }

    ByteBuf(byte[] bytes, int written) {
        this.bytes = bytes;
        this.writer = written;
    }

    private void room(int more) {
        int needed = writer + more;
        if (needed > bytes.length) {
            byte[] larger = new byte[Math.max(needed, bytes.length * 2 + 32)];
            for (int i = 0; i < writer; i++) {
                larger[i] = bytes[i];
            }
            bytes = larger;
        }
    }

    private int taken(int count) {
        if (count < 0 || count > writer - reader) {
            throw new IndexOutOfBoundsException("readerIndex(" + reader + ") + length(" + count
                + ") exceeds writerIndex(" + writer + ")");
        }
        int at = reader;
        reader += count;
        return at;
    }

    public int readerIndex() {
        return reader;
    }

    public ByteBuf readerIndex(int index) {
        if (index < 0 || index > writer) {
            throw new IndexOutOfBoundsException("readerIndex: " + index);
        }
        reader = index;
        return this;
    }

    public int writerIndex() {
        return writer;
    }

    public int readableBytes() {
        return writer - reader;
    }

    public boolean isReadable() {
        return writer > reader;
    }

    public boolean isReadable(int count) {
        return writer - reader >= count;
    }

    public ByteBuf clear() {
        reader = 0;
        writer = 0;
        return this;
    }

    public ByteBuf skipBytes(int count) {
        taken(count);
        return this;
    }

    public boolean release() {
        return true;
    }

    public ByteBuf retain() {
        return this;
    }

    public ByteBuf writeByte(int value) {
        room(1);
        bytes[writer++] = (byte) value;
        return this;
    }

    public ByteBuf writeBoolean(boolean value) {
        return writeByte(value ? 1 : 0);
    }

    public ByteBuf writeShort(int value) {
        writeByte(value >> 8);
        return writeByte(value);
    }

    public ByteBuf writeInt(int value) {
        writeShort(value >> 16);
        return writeShort(value);
    }

    public ByteBuf writeLong(long value) {
        writeInt((int) (value >> 32));
        return writeInt((int) value);
    }

    public ByteBuf writeFloat(float value) {
        return writeInt(Float.floatToRawIntBits(value));
    }

    public ByteBuf writeDouble(double value) {
        return writeLong(Double.doubleToRawLongBits(value));
    }

    public ByteBuf writeBytes(byte[] source) {
        room(source.length);
        for (byte value : source) {
            bytes[writer++] = value;
        }
        return this;
    }

    public ByteBuf writeBytes(ByteBuf source) {
        byte[] moved = new byte[source.readableBytes()];
        source.readBytes(moved);
        return writeBytes(moved);
    }

    public byte readByte() {
        return bytes[taken(1)];
    }

    public short readUnsignedByte() {
        return (short) (readByte() & 255);
    }

    public boolean readBoolean() {
        return readByte() != 0;
    }

    public short readShort() {
        int at = taken(2);
        return (short) (bytes[at] << 8 | bytes[at + 1] & 255);
    }

    public int readUnsignedShort() {
        return readShort() & 65535;
    }

    public int readInt() {
        int high = readUnsignedShort();
        return high << 16 | readUnsignedShort();
    }

    public long readUnsignedInt() {
        return readInt() & 0xffffffffL;
    }

    public long readLong() {
        long high = readInt();
        return high << 32 | readInt() & 0xffffffffL;
    }

    public float readFloat() {
        return Float.intBitsToFloat(readInt());
    }

    public double readDouble() {
        return Double.longBitsToDouble(readLong());
    }

    public ByteBuf readBytes(byte[] target) {
        int at = taken(target.length);
        for (int i = 0; i < target.length; i++) {
            target[i] = bytes[at + i];
        }
        return this;
    }

    public ByteBuf readBytes(int count) {
        if (count < 0 || count > readableBytes()) {
            taken(count);
        }
        byte[] moved = new byte[count];
        readBytes(moved);
        return new ByteBuf(moved, count);
    }
}
