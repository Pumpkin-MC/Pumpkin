/*
 * See `Writer.java`: UTF-8, UTF-16BE/LE, ISO-8859-1 and US-ASCII, an unmappable or unpaired
 * char written as '?' (U+FFFD in UTF-16), as the JDK's encoders replace; any other charset is refused.
 */
package java.io;

public class OutputStreamWriter extends Writer {
    private final OutputStream out;
    private final int kind;
    private int high = -1;

    public OutputStreamWriter(OutputStream out) {
        if (out == null) {
            throw new NullPointerException("out");
        }
        this.out = out;
        this.kind = 0;
    }

    public OutputStreamWriter(OutputStream out, String charset) throws UnsupportedEncodingException {
        if (out == null || charset == null) {
            throw new NullPointerException(out == null ? "out" : "charsetName");
        }
        this.out = out;
        this.kind = charsetKind(charset);
    }

    public OutputStreamWriter(OutputStream out, java.nio.charset.Charset charset) {
        if (out == null || charset == null) {
            throw new NullPointerException(out == null ? "out" : "charset");
        }
        this.out = out;
        this.kind = charsetKind(charset.name());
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

    /** What an unpaired surrogate becomes: U+FFFD in UTF-16, '?' in the others. */
    private int replacement() {
        return kind == 1 || kind == 2 ? 0xfffd : '?';
    }

    private void code(int cp) throws IOException {
        switch (kind) {
            case 0 -> {
                if (cp < 0x80) {
                    out.write(cp);
                } else if (cp < 0x800) {
                    out.write(0xc0 | cp >> 6);
                    out.write(0x80 | cp & 0x3f);
                } else if (cp < 0x10000) {
                    out.write(0xe0 | cp >> 12);
                    out.write(0x80 | cp >> 6 & 0x3f);
                    out.write(0x80 | cp & 0x3f);
                } else {
                    out.write(0xf0 | cp >> 18);
                    out.write(0x80 | cp >> 12 & 0x3f);
                    out.write(0x80 | cp >> 6 & 0x3f);
                    out.write(0x80 | cp & 0x3f);
                }
            }
            case 1, 2 -> {
                if (cp >= 0x10000) {
                    int v = cp - 0x10000;
                    unit(0xd800 | v >> 10);
                    unit(0xdc00 | v & 0x3ff);
                } else {
                    unit(cp);
                }
            }
            case 3 -> out.write(cp < 0x100 ? cp : '?');
            default -> out.write(cp < 0x80 ? cp : '?');
        }
    }

    private void unit(int u) throws IOException {
        if (kind == 1) {
            out.write(u >> 8);
            out.write(u & 0xff);
        } else {
            out.write(u & 0xff);
            out.write(u >> 8);
        }
    }

    @Override
    public void write(char[] buffer, int offset, int length) throws IOException {
        for (int i = offset; i < offset + length; i++) {
            char c = buffer[i];
            if (high >= 0) {
                int pending = high;
                high = -1;
                if (c >= 0xdc00 && c <= 0xdfff) {
                    code(0x10000 + ((pending - 0xd800) << 10) + (c - 0xdc00));
                    continue;
                }
                code(replacement());
            }
            if (c >= 0xd800 && c <= 0xdbff) {
                high = c;
            } else if (c >= 0xdc00 && c <= 0xdfff) {
                code(replacement());
            } else {
                code(c);
            }
        }
    }

    @Override
    public void flush() throws IOException {
        out.flush();
    }

    @Override
    public void close() throws IOException {
        if (high >= 0) {
            high = -1;
            code(replacement());
        }
        out.close();
    }
}
