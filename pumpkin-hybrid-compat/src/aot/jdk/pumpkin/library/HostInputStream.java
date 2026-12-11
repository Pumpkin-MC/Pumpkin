/*
 * Host-backed `InputStream` for classpath resources without materializing large archives in the
 * module arena. Compiled into `library/` alongside `HostStreams`.
 */
package pumpkin.library;

import java.io.IOException;
import java.io.InputStream;

public class HostInputStream extends InputStream {
    private final int handle;
    private String buffer = "";
    private int position;

    public HostInputStream(int handle) {
        this.handle = handle;
    }

    public int hostHandle() {
        return handle;
    }

    @Override
    public int read() throws IOException {
        if (position >= buffer.length()) {
            buffer = HostFiles.readChunk(handle, 4096);
            position = 0;
            if (buffer == null || buffer.isEmpty()) {
                return -1;
            }
        }
        return buffer.charAt(position++) & 0xff;
    }

    @Override
    public void close() throws IOException {
        HostFiles.closeStream(handle);
    }
}
