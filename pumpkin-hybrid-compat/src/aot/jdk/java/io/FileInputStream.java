/* See `Reader.java`: host-backed file stream without loading the whole file into the arena. */
package java.io;

public class FileInputStream extends InputStream {
    private final int handle;
    private String buffer = "";
    private int position;

    public FileInputStream(File file) throws FileNotFoundException {
        if (file == null) {
            throw new NullPointerException();
        }
        int opened = pumpkin.library.HostFiles.openFile(file);
        if (opened < 0) {
            throw new FileNotFoundException(String.valueOf(file));
        }
        this.handle = opened;
    }

    public int pumpkinHandle() {
        return handle;
    }

    @Override
    public int read() throws IOException {
        if (position >= buffer.length()) {
            buffer = pumpkin.library.HostFiles.readChunk(handle, 4096);
            position = 0;
            if (buffer == null || buffer.isEmpty()) {
                return -1;
            }
        }
        return buffer.charAt(position++) & 0xff;
    }

    @Override
    public void close() throws IOException {
        pumpkin.library.HostFiles.closeStream(handle);
    }
}
