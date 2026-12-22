/*
 * The general frontend's `java.util.BitSet`: the bits in words of 64. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util;

public class BitSet {
    private long[] words;

    public BitSet() {
        this(64);
    }

    public BitSet(int bits) {
        if (bits < 0) {
            throw new NegativeArraySizeException("nbits < 0");
        }
        words = new long[(bits + 63) >> 6];
    }

    public static BitSet valueOf(byte[] bytes) {
        BitSet set = new BitSet(bytes.length * 8);
        for (int i = 0; i < bytes.length; i++) {
            set.words[i >> 3] |= (bytes[i] & 0xFFL) << ((i & 7) * 8);
        }
        return set;
    }

    public static BitSet valueOf(long[] longs) {
        BitSet set = new BitSet(longs.length * 64);
        for (int i = 0; i < longs.length; i++) {
            set.words[i] = longs[i];
        }
        return set;
    }

    /** How many words hold a bit. */
    private int used() {
        int used = words.length;
        while (used > 0 && words[used - 1] == 0) {
            used--;
        }
        return used;
    }

    private static void check(int bit) {
        if (bit < 0) {
            throw new IndexOutOfBoundsException("bitIndex < 0");
        }
    }

    private void grow(int count) {
        if (count > words.length) {
            long[] more = new long[Math.max(words.length * 2, count)];
            for (int i = 0; i < words.length; i++) {
                more[i] = words[i];
            }
            words = more;
        }
    }

    public Object clone() {
        return valueOf(words);
    }

    public boolean get(int bit) {
        check(bit);
        return (bit >> 6) < words.length && (words[bit >> 6] & (1L << (bit & 63))) != 0;
    }

    public void set(int bit) {
        check(bit);
        grow((bit >> 6) + 1);
        words[bit >> 6] |= 1L << (bit & 63);
    }

    public void set(int bit, boolean value) {
        if (value) {
            set(bit);
        } else {
            clear(bit);
        }
    }

    public void set(int from, int to) {
        for (int bit = from; bit < to; bit++) {
            set(bit);
        }
    }

    public void clear(int from, int to) {
        for (int bit = from; bit < to; bit++) {
            clear(bit);
        }
    }

    public void clear(int bit) {
        check(bit);
        if ((bit >> 6) < words.length) {
            words[bit >> 6] &= ~(1L << (bit & 63));
        }
    }

    public void clear() {
        for (int i = 0; i < words.length; i++) {
            words[i] = 0;
        }
    }

    public void flip(int bit) {
        set(bit, !get(bit));
    }

    public int length() {
        int used = used();
        return used == 0 ? 0 : used * 64 - Long.numberOfLeadingZeros(words[used - 1]);
    }

    public int size() {
        return words.length * 64;
    }

    public boolean isEmpty() {
        return used() == 0;
    }

    public int cardinality() {
        int count = 0;
        for (int bit = nextSetBit(0); bit >= 0; bit = nextSetBit(bit + 1)) {
            count++;
        }
        return count;
    }

    public int nextSetBit(int from) {
        check(from);
        for (int bit = from; (bit >> 6) < words.length; bit++) {
            if (words[bit >> 6] == 0) {
                bit |= 63;
            } else if (get(bit)) {
                return bit;
            }
        }
        return -1;
    }

    public int nextClearBit(int from) {
        int bit = from;
        while (get(bit)) {
            bit++;
        }
        return bit;
    }

    public void or(BitSet other) {
        grow(other.words.length);
        for (int i = 0; i < other.words.length; i++) {
            words[i] |= other.words[i];
        }
    }

    public void and(BitSet other) {
        for (int i = 0; i < words.length; i++) {
            words[i] &= i < other.words.length ? other.words[i] : 0;
        }
    }

    public void andNot(BitSet other) {
        for (int i = 0; i < Math.min(words.length, other.words.length); i++) {
            words[i] &= ~other.words[i];
        }
    }

    public boolean intersects(BitSet other) {
        for (int i = 0; i < Math.min(words.length, other.words.length); i++) {
            if ((words[i] & other.words[i]) != 0) {
                return true;
            }
        }
        return false;
    }

    public byte[] toByteArray() {
        byte[] bytes = new byte[(length() + 7) / 8];
        for (int i = 0; i < bytes.length; i++) {
            bytes[i] = (byte) (words[i >> 3] >>> ((i & 7) * 8));
        }
        return bytes;
    }

    public long[] toLongArray() {
        long[] longs = new long[used()];
        for (int i = 0; i < longs.length; i++) {
            longs[i] = words[i];
        }
        return longs;
    }

    @Override
    public boolean equals(Object other) {
        if (!(other instanceof BitSet)) {
            return false;
        }
        BitSet set = (BitSet) other;
        int used = used();
        if (used != set.used()) {
            return false;
        }
        for (int i = 0; i < used; i++) {
            if (words[i] != set.words[i]) {
                return false;
            }
        }
        return true;
    }

    @Override
    public int hashCode() {
        long hash = 1234;
        for (int i = used() - 1; i >= 0; i--) {
            hash ^= words[i] * (i + 1);
        }
        return (int) ((hash >> 32) ^ hash);
    }
}
