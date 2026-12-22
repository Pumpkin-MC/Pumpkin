/* Minecraft's `Utf8String`, without Netty's allocator. See `HostCodec`. */
package pumpkin.codecs;

import io.netty.buffer.ByteBuf;
import net.minecraft.network.VarInt;

public final class Utf8String {
    private Utf8String() {}

    public static String read(ByteBuf buffer, int most) {
        int length = VarInt.read(buffer);
        if (length > most * 3) {
            throw new IllegalStateException("The received encoded string buffer length is longer than maximum allowed ("
                + length + " > " + most * 3 + ")");
        }
        if (length < 0) {
            throw new IllegalStateException("The received encoded string buffer length is less than zero! Weird string!");
        }
        byte[] bytes = new byte[length];
        buffer.readBytes(bytes);
        String text = decode(bytes);
        if (text.length() > most) {
            throw new IllegalStateException("The received string length is longer than maximum allowed ("
                + text.length() + " > " + most + ")");
        }
        return text;
    }

    public static void write(ByteBuf buffer, CharSequence text, int most) {
        if (text.length() > most) {
            throw new IllegalStateException("String too big (was " + text.length() + " characters, max " + most + ")");
        }
        byte[] bytes = encode(text);
        VarInt.write(buffer, bytes.length);
        buffer.writeBytes(bytes);
    }

    /** As the JDK does: half a surrogate pair becomes `?`. */
    static byte[] encode(CharSequence text) {
        byte[] bytes = new byte[text.length() * 3];
        int size = 0;
        for (int i = 0; i < text.length(); i++) {
            int point = text.charAt(i);
            if (point >= 0xD800 && point < 0xE000) {
                char next = i + 1 < text.length() ? text.charAt(i + 1) : 0;
                if (point < 0xDC00 && next >= 0xDC00 && next < 0xE000) {
                    point = 0x10000 + ((point - 0xD800) << 10) + (next - 0xDC00);
                    i++;
                } else {
                    point = '?';
                }
            }
            if (point < 0x80) {
                bytes[size++] = (byte) point;
            } else if (point < 0x800) {
                bytes[size++] = (byte) (0xC0 | point >> 6);
                bytes[size++] = (byte) (0x80 | point & 63);
            } else if (point < 0x10000) {
                bytes[size++] = (byte) (0xE0 | point >> 12);
                bytes[size++] = (byte) (0x80 | point >> 6 & 63);
                bytes[size++] = (byte) (0x80 | point & 63);
            } else {
                bytes[size++] = (byte) (0xF0 | point >> 18);
                bytes[size++] = (byte) (0x80 | point >> 12 & 63);
                bytes[size++] = (byte) (0x80 | point >> 6 & 63);
                bytes[size++] = (byte) (0x80 | point & 63);
            }
        }
        byte[] kept = new byte[size];
        for (int i = 0; i < size; i++) {
            kept[i] = bytes[i];
        }
        return kept;
    }

    /** A malformed sequence becomes U+FFFD, one for each byte it takes. */
    static String decode(byte[] bytes) {
        StringBuilder text = new StringBuilder();
        int at = 0;
        while (at < bytes.length) {
            int first = bytes[at++] & 255;
            int more = first < 0x80 ? 0 : first >= 0xC2 && first < 0xE0 ? 1 : first >= 0xE0 && first < 0xF0 ? 2
                : first >= 0xF0 && first < 0xF5 ? 3 : -1;
            int point = more == 0 ? first : first & (0x3F >> more);
            boolean valid = more >= 0 && at + more <= bytes.length;
            for (int i = 0; valid && i < more; i++) {
                int next = bytes[at + i] & 255;
                valid = next >= 0x80 && next < 0xC0;
                point = point << 6 | next & 63;
            }
            if (!valid || more == 2 && (point < 0x800 || point >= 0xD800 && point < 0xE000)
                || more == 3 && (point < 0x10000 || point > 0x10FFFF)) {
                text.append((char) 0xFFFD);
                continue;
            }
            at += more;
            if (point < 0x10000) {
                text.append((char) point);
            } else {
                text.append((char) (0xD800 + (point - 0x10000 >> 10)));
                text.append((char) (0xDC00 + (point - 0x10000 & 1023)));
            }
        }
        return text.toString();
    }
}
