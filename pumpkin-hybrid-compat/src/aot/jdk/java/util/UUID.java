/*
 * The general frontend's `java.util.UUID`: its two halves, the canonical text and the JDK's
 * equality, hash and order, `fromString`, `nameUUIDFromBytes`, and `randomUUID` from a
 * generator seeded with the clock. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util;

public final class UUID implements Comparable<UUID> {
    private final long mostSigBits;
    private final long leastSigBits;

    public UUID(long mostSigBits, long leastSigBits) {
        this.mostSigBits = mostSigBits;
        this.leastSigBits = leastSigBits;
    }

    public long getMostSignificantBits() {
        return mostSigBits;
    }

    public long getLeastSignificantBits() {
        return leastSigBits;
    }

    public int version() {
        return (int) ((mostSigBits >> 12) & 0x0f);
    }

    private static void hex(StringBuilder out, long value, int digits) {
        for (int i = digits - 1; i >= 0; i--) {
            int digit = (int) ((value >>> (i * 4)) & 0xf);
            out.append((char) (digit < 10 ? '0' + digit : 'a' + digit - 10));
        }
    }

    public String toString() {
        StringBuilder out = new StringBuilder(36);
        hex(out, mostSigBits >>> 32, 8);
        out.append('-');
        hex(out, mostSigBits >>> 16, 4);
        out.append('-');
        hex(out, mostSigBits, 4);
        out.append('-');
        hex(out, leastSigBits >>> 48, 4);
        out.append('-');
        hex(out, leastSigBits, 12);
        return out.toString();
    }

    /** A version 4 UUID. shortcut: from a generator seeded with the clock, not a secure one. */
    public static UUID randomUUID() {
        Random random = new Random(System.nanoTime());
        long most = (random.nextLong() & ~0xf000L) | 0x4000L;
        long least = (random.nextLong() & 0x3fffffffffffffffL) | 0x8000000000000000L;
        return new UUID(most, least);
    }

    /** A version 3 UUID: the name's MD5. */
    public static UUID nameUUIDFromBytes(byte[] name) {
        byte[] data = new byte[((name.length + 8) / 64 + 1) * 64];
        for (int i = 0; i < name.length; i++) {
            data[i] = name[i];
        }
        data[name.length] = (byte) 0x80;
        for (int i = 0; i < 8; i++) {
            data[data.length - 8 + i] = (byte) (((long) name.length * 8) >>> (8 * i));
        }
        int[] shifts = {7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21};
        int a0 = 0x67452301, b0 = 0xefcdab89, c0 = 0x98badcfe, d0 = 0x10325476;
        for (int block = 0; block < data.length; block += 64) {
            int a = a0, b = b0, c = c0, d = d0;
            for (int i = 0; i < 64; i++) {
                int round = i / 16;
                int mixed = round == 0 ? (b & c) | (~b & d) : round == 1 ? (d & b) | (~d & c) : round == 2 ? b ^ c ^ d : c ^ (b | ~d);
                int at = block + 4 * ((round == 0 ? i : round == 1 ? 5 * i + 1 : round == 2 ? 3 * i + 5 : 7 * i) & 15);
                int word = little(data, at);
                int sine = (int) (long) (Math.abs(Math.sin(i + 1)) * 4294967296.0);
                int sum = a + mixed + sine + word;
                int shift = shifts[4 * round + (i & 3)];
                a = d;
                d = c;
                c = b;
                b += (sum << shift) | (sum >>> (32 - shift));
            }
            a0 += a;
            b0 += b;
            c0 += c;
            d0 += d;
        }
        long most = ((long) swapped(a0) << 32) | (swapped(b0) & 0xffffffffL);
        long least = ((long) swapped(c0) << 32) | (swapped(d0) & 0xffffffffL);
        return new UUID((most & ~0xf000L) | 0x3000L, (least & 0x3fffffffffffffffL) | 0x8000000000000000L);
    }

    private static int swapped(int value) {
        return value << 24 | (value & 0xff00) << 8 | (value >>> 8 & 0xff00) | value >>> 24;
    }

    private static int little(byte[] data, int at) {
        return (data[at] & 255) | (data[at + 1] & 255) << 8 | (data[at + 2] & 255) << 16 | (data[at + 3] & 255) << 24;
    }

    /** The JDK's parse of the five dash-separated hex fields. */
    public static UUID fromString(String name) {
        int length = name.length();
        if (length > 36) {
            throw new IllegalArgumentException("UUID string too large");
        }
        int dash1 = name.indexOf('-', 0);
        int dash2 = name.indexOf('-', dash1 + 1);
        int dash3 = name.indexOf('-', dash2 + 1);
        int dash4 = name.indexOf('-', dash3 + 1);
        int dash5 = name.indexOf('-', dash4 + 1);
        if (dash4 < 0 || dash5 >= 0) {
            throw new IllegalArgumentException("Invalid UUID string: " + name);
        }
        long most = field(name, 0, dash1) & 0xffffffffL;
        most <<= 16;
        most |= field(name, dash1 + 1, dash2) & 0xffffL;
        most <<= 16;
        most |= field(name, dash2 + 1, dash3) & 0xffffL;
        long least = field(name, dash3 + 1, dash4) & 0xffffL;
        least <<= 48;
        least |= field(name, dash4 + 1, length) & 0xffffffffffffL;
        return new UUID(most, least);
    }

    private static long field(String name, int start, int end) {
        if (start >= end) {
            throw new NumberFormatException("Error at index 0 in: \"" + name.substring(start, end) + "\"");
        }
        long value = 0;
        for (int i = start; i < end; i++) {
            char c = name.charAt(i);
            int digit = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
            if (digit < 0) {
                throw new NumberFormatException("Error at index " + (i - start) + " in: \"" + name.substring(start, end) + "\"");
            }
            value = (value << 4) | digit;
        }
        return value;
    }

    public int hashCode() {
        long hilo = mostSigBits ^ leastSigBits;
        return ((int) (hilo >> 32)) ^ (int) hilo;
    }

    public boolean equals(Object other) {
        if (!(other instanceof UUID id)) {
            return false;
        }
        return mostSigBits == id.mostSigBits && leastSigBits == id.leastSigBits;
    }

    public int compareTo(UUID other) {
        int mostSigBits = Long.compare(this.mostSigBits, other.mostSigBits);
        return mostSigBits != 0 ? mostSigBits : Long.compare(this.leastSigBits, other.leastSigBits);
    }
}
