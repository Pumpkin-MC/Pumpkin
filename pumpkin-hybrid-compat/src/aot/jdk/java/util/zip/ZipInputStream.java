/* See `Reader.java`: host-backed ZIP stream for `ZipInputStream`. */
package java.util.zip;

import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import pumpkin.library.HostFiles;
import pumpkin.library.HostInputStream;

public class ZipInputStream extends InputStream {
    private final int zipHandle;
    private String buffer = "";
    private int position;

    public ZipInputStream(InputStream in) {
        if (in == null) {
            throw new NullPointerException("in is null");
        }
        int streamHandle;
        if (in instanceof HostInputStream host) {
            streamHandle = host.hostHandle();
        } else if (in instanceof FileInputStream file) {
            streamHandle = file.pumpkinHandle();
        } else {
            // Unmodelled InputStream: report UNSUPPORTED.
            Runtime.getRuntime();
            streamHandle = -1;
        }
        this.zipHandle = HostFiles.openZip(streamHandle);
    }

    public int pumpkinZipHandle() {
        return zipHandle;
    }

    public ZipEntry getNextEntry() throws IOException {
        buffer = "";
        position = 0;
        if (zipHandle < 0) {
            throw new IOException("invalid zip");
        }
        String name = HostFiles.nextZipEntry(zipHandle);
        if (name == null) {
            return null;
        }
        return new ZipEntry(name, HostFiles.zipEntryIsDirectory(zipHandle));
    }

    public void closeEntry() throws IOException {
        buffer = "";
        position = 0;
    }

    @Override
    public int read() throws IOException {
        if (position >= buffer.length()) {
            buffer = HostFiles.readZipChunk(zipHandle, 4096);
            position = 0;
            if (buffer == null || buffer.isEmpty()) {
                return -1;
            }
        }
        return buffer.charAt(position++) & 0xff;
    }

    @Override
    public void close() throws IOException {
        buffer = "";
        position = 0;
        HostFiles.closeZip(zipHandle);
    }
}
