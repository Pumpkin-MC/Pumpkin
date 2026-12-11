/* See `Reader.java`. */
package java.io;

public abstract class InputStream implements Closeable {
    public InputStream() {}

    public abstract int read() throws IOException;

    public int read(byte[] buffer, int offset, int length) throws IOException {
        if (length == 0) {
            return 0;
        }
        int c = read();
        if (c == -1) {
            return -1;
        }
        buffer[offset] = (byte) c;
        int count = 1;
        while (count < length) {
            c = read();
            if (c == -1) {
                break;
            }
            buffer[offset + count++] = (byte) c;
        }
        return count;
    }

    public int read(byte[] buffer) throws IOException {
        return read(buffer, 0, buffer.length);
    }

    public byte[] readAllBytes() throws IOException {
        byte[] buf = new byte[4096];
        int total = 0;
        for (;;) {
            if (total == buf.length) {
                byte[] grown = new byte[buf.length * 2];
                for (int i = 0; i < total; i++) {
                    grown[i] = buf[i];
                }
                buf = grown;
            }
            int n = read(buf, total, buf.length - total);
            if (n == -1) {
                break;
            }
            total += n;
        }
        byte[] exact = new byte[total];
        for (int i = 0; i < total; i++) {
            exact[i] = buf[i];
        }
        return exact;
    }

    public void close() throws IOException {}
}
