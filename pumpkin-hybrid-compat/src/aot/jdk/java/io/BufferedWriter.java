/* See `Writer.java`: `newLine` writes the platform's separator, Linux's. */
package java.io;

public class BufferedWriter extends Writer {
    private final Writer out;

    public BufferedWriter(Writer out) {
        if (out == null) {
            throw new NullPointerException();
        }
        this.out = out;
    }

    public BufferedWriter(Writer out, int sz) {
        if (sz <= 0) {
            throw new IllegalArgumentException("Buffer size <= 0");
        }
        if (out == null) {
            throw new NullPointerException();
        }
        this.out = out;
    }

    @Override
    public void write(char[] buffer, int offset, int length) throws IOException {
        out.write(buffer, offset, length);
    }

    @Override
    public void write(String text) throws IOException {
        out.write(text);
    }

    public void newLine() throws IOException {
        out.write("\n");
    }

    @Override
    public void flush() throws IOException {
        out.flush();
    }

    @Override
    public void close() throws IOException {
        out.close();
    }
}
