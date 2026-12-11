/* See `Writer.java`: in-memory writer backed by `StringBuilder` (avoids `StringBuffer`). */
package java.io;

public class StringWriter extends Writer {
    private final StringBuilder buf;

    public StringWriter() {
        this.buf = new StringBuilder();
    }

    public StringWriter(int initialSize) {
        if (initialSize < 0) {
            throw new IllegalArgumentException("Negative buffer size");
        }
        this.buf = new StringBuilder(initialSize);
    }

    @Override
    public void write(int c) {
        buf.append((char) c);
    }

    @Override
    public void write(char[] cbuf, int off, int len) {
        if (off < 0 || len < 0 || off > cbuf.length - len) {
            throw new IndexOutOfBoundsException();
        }
        for (int i = 0; i < len; i++) {
            buf.append(cbuf[off + i]);
        }
    }

    @Override
    public void write(String str) {
        buf.append(str);
    }

    public void write(String str, int off, int len) {
        buf.append(str.substring(off, off + len));
    }

    @Override
    public StringWriter append(CharSequence csq) {
        write(String.valueOf(csq));
        return this;
    }

    @Override
    public StringWriter append(CharSequence csq, int start, int end) {
        write(String.valueOf(csq == null ? "null" : csq).substring(start, end));
        return this;
    }

    @Override
    public StringWriter append(char c) {
        write(c);
        return this;
    }

    @Override
    public String toString() {
        return buf.toString();
    }

    @Override
    public void flush() {}

    @Override
    public void close() throws IOException {}
}
