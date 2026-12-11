/*
 * See `Reader.java`: UTF-8, UTF-16BE/LE, ISO-8859-1 and US-ASCII, decoding malformed input to
 * U+FFFD as the JDK's decoders do; a surrogate in UTF-16 and any other charset are refused. `getEncoding` gives the
 * JDK's historical names.
 */
package java.io;

public class InputStreamReader extends Reader {
    private final InputStream in;
    private final String historical;
    private final int kind;
    private int pending = -1;

    public InputStreamReader(InputStream in) {
        if (in == null) {
            throw new NullPointerException("in");
        }
        this.in = in;
        this.kind = 0;
        this.historical = "UTF8";
    }

    public InputStreamReader(InputStream in, String charset) throws UnsupportedEncodingException {
        if (in == null || charset == null) {
            throw new NullPointerException(in == null ? "in" : "charsetName");
        }
        this.in = in;
        this.kind = charsetKind(charset);
        this.historical = charsetHistorical(charset);
    }

    public InputStreamReader(InputStream in, java.nio.charset.Charset charset) {
        if (in == null || charset == null) {
            throw new NullPointerException(in == null ? "in" : "charset");
        }
        this.in = in;
        String name = charset.name();
        this.kind = charsetKind(name);
        this.historical = charsetHistorical(name);
    }

    private static int charsetKind(String charset) {
        String name = charset.toUpperCase(java.util.Locale.ROOT).replace("_", "-");
        return switch (name) {
            case "UTF-8", "UTF8" -> 0;
            case "UTF-16BE", "UNICODEBIGUNMARKED" -> 1;
            case "UTF-16LE", "UNICODELITTLEUNMARKED" -> 2;
            case "ISO-8859-1", "ISO8859-1", "LATIN1" -> 3;
            case "US-ASCII", "ASCII" -> 4;
            default -> {
                // Unmodelled: the call reports `UNSUPPORTED`.
                Runtime.getRuntime();
                yield 3;
            }
        };
    }

    private static String charsetHistorical(String charset) {
        String name = charset.toUpperCase(java.util.Locale.ROOT).replace("_", "-");
        return switch (name) {
            case "UTF-8", "UTF8" -> "UTF8";
            case "UTF-16BE", "UNICODEBIGUNMARKED" -> "UnicodeBigUnmarked";
            case "UTF-16LE", "UNICODELITTLEUNMARKED" -> "UnicodeLittleUnmarked";
            case "ISO-8859-1", "ISO8859-1", "LATIN1" -> "ISO8859_1";
            case "US-ASCII", "ASCII" -> "ASCII";
            default -> name;
        };
    }

    public String getEncoding() {
        return historical;
    }

    private int unit() throws IOException {
        if (pending >= 0) {
            int c = pending;
            pending = -1;
            return c;
        }
        switch (kind) {
            case 1, 2 -> {
                int a = in.read();
                if (a == -1) {
                    return -1;
                }
                int b = in.read();
                if (b == -1) {
                    return 0xfffd;
                }
                int unit = kind == 1 ? (a << 8 | b) : (b << 8 | a);
                // The JDK's UTF-16 decoders handle surrogates by rules not modelled here.
                if (unit >= 0xd800 && unit <= 0xdfff) {
                    // Unmodelled: the call reports `UNSUPPORTED`.
                    Runtime.getRuntime();
                }
                return unit;
            }
            case 3 -> {
                return in.read();
            }
            case 4 -> {
                int a = in.read();
                return a < 0 ? -1 : a < 0x80 ? a : 0xfffd;
            }
            default -> {
                return utf8();
            }
        }
    }

    private int lookahead = -2;

    private int peekByte() throws IOException {
        if (lookahead == -2) {
            lookahead = in.read();
        }
        return lookahead;
    }

    private int takeByte() throws IOException {
        int b = peekByte();
        lookahead = -2;
        return b;
    }

    /** One UTF-16 unit of UTF-8, with the JDK decoder's replacements. */
    private int utf8() throws IOException {
        int b0 = takeByte();
        if (b0 < 0) {
            return -1;
        }
        if (b0 < 0x80) {
            return b0;
        }
        int need;
        int low = 0x80;
        int high = 0xbf;
        int cp;
        if (b0 >= 0xc2 && b0 <= 0xdf) {
            need = 1;
            cp = b0 & 0x1f;
        } else if (b0 >= 0xe0 && b0 <= 0xef) {
            need = 2;
            cp = b0 & 0x0f;
            // After 0xED the JDK takes any continuation and refuses the surrogate once it has
            // the three bytes, as one malformed sequence.
            if (b0 == 0xe0) low = 0xa0;
        } else if (b0 >= 0xf0 && b0 <= 0xf4) {
            need = 3;
            cp = b0 & 0x07;
            if (b0 == 0xf0) low = 0x90;
            if (b0 == 0xf4) high = 0x8f;
        } else {
            return 0xfffd;
        }
        for (int i = 0; i < need; i++) {
            int b = peekByte();
            if (b < low || b > high) {
                return 0xfffd;
            }
            takeByte();
            cp = cp << 6 | (b & 0x3f);
            low = 0x80;
            high = 0xbf;
        }
        if (cp >= 0xd800 && cp <= 0xdfff) {
            return 0xfffd;
        }
        if (cp >= 0x10000) {
            cp -= 0x10000;
            pending = 0xdc00 | (cp & 0x3ff);
            return 0xd800 | (cp >> 10);
        }
        return cp;
    }

    @Override
    public int read(char[] buffer, int offset, int length) throws IOException {
        if (length == 0) {
            return 0;
        }
        int count = 0;
        while (count < length) {
            int c = unit();
            if (c == -1) {
                break;
            }
            buffer[offset + count++] = (char) c;
        }
        return count == 0 ? -1 : count;
    }

    @Override
    public void close() throws IOException {
        in.close();
    }
}
