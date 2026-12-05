/*
 * The general frontend's `java.io` writing streams over the host's `HostFiles.write`:
 * `Writer`, `BufferedWriter`, `OutputStreamWriter`, `OutputStream` and `FileOutputStream`.
 * See `Reader.java`.
 */
package java.io;

public abstract class Writer implements Appendable, Closeable {
    protected Writer() {}

    public abstract void write(char[] buffer, int offset, int length) throws IOException;

    public abstract void flush() throws IOException;

    public abstract void close() throws IOException;

    public void write(int c) throws IOException {
        write(new char[] {(char) c}, 0, 1);
    }

    public void write(String text) throws IOException {
        write(text.toCharArray(), 0, text.length());
    }

    /** `Appendable`, as Gson's `toJson(src, writer)` writes through it. */
    public Writer append(CharSequence text) throws IOException {
        write(String.valueOf(text));
        return this;
    }

    public Writer append(CharSequence text, int start, int end) throws IOException {
        write(String.valueOf(text == null ? "null" : text).substring(start, end));
        return this;
    }

    public Writer append(char c) throws IOException {
        write(c);
        return this;
    }
}
