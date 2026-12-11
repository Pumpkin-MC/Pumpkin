/* See `Reader.java`: lines end at `\n`, `\r` or `\r\n`, as the JDK's `readLine`. */
package java.io;

public class BufferedReader extends Reader {
    private final Reader in;
    private int pending = -2;

    public BufferedReader(Reader in) {
        if (in == null) {
            throw new NullPointerException();
        }
        this.in = in;
    }

    public BufferedReader(Reader in, int sz) {
        if (sz <= 0) {
            throw new IllegalArgumentException("Buffer size <= 0");
        }
        if (in == null) {
            throw new NullPointerException();
        }
        this.in = in;
    }

    private int next() throws IOException {
        if (pending != -2) {
            int c = pending;
            pending = -2;
            return c;
        }
        return in.read();
    }

    @Override
    public int read() throws IOException {
        return next();
    }

    @Override
    public int read(char[] buffer, int offset, int length) throws IOException {
        if (length == 0) {
            return 0;
        }
        int count = 0;
        while (count < length) {
            int c = next();
            if (c == -1) {
                break;
            }
            buffer[offset + count++] = (char) c;
        }
        return count == 0 ? -1 : count;
    }

    public String readLine() throws IOException {
        StringBuilder line = new StringBuilder();
        int c = next();
        if (c == -1) {
            return null;
        }
        while (c != -1 && c != '\n' && c != '\r') {
            line.append((char) c);
            c = next();
        }
        if (c == '\r') {
            int after = next();
            if (after != '\n') {
                pending = after;
            }
        }
        return line.toString();
    }

    @Override
    public void close() throws IOException {
        in.close();
    }
}
