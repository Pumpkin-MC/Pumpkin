/*
 * The host's file primitives under the general frontend's `java.io` streams: a file's bytes as
 * a string of chars 0-255, and their replacement. The server keeps both inside its directory.
 * No class file of it is compiled: its calls are the server's. Kept here as the contract.
 */
package pumpkin.library;

import java.io.File;
import java.nio.file.Path;

public final class HostFiles {
    private HostFiles() {}

    /** The file's bytes, one char each; `null` when it cannot be read. */
    public static native String read(File file);

    /** Writes the bytes, one per char; `false` when it cannot. */
    public static native boolean write(File file, String bytes);

    /**
     * The entries of a directory whose names match a glob of literal characters and `*`, in
     * the order the file system lists them; `null` when it cannot be listed.
     */
    public static native Path[] list(Path directory, String glob);

    /** The files of a directory, as `File.listFiles()` gives them; `null` when it is none. */
    public static native File[] files(File directory);

    /** Opens `file` on the host; returns a stream handle `>= 0` or `-1` if it cannot be read. */
    public static native int openFile(File file);

    /** Opens a classpath resource relative to `className`; returns a handle `>= 0` or `-1`. */
    public static native int openResource(String className, String path);

    /** Reads up to `maxBytes` bytes encoded as chars 0-255; `""` on EOF, `null` on error. */
    public static native String readChunk(int handle, int maxBytes);

    /** Closes a host stream handle. */
    public static native void closeStream(int handle);

    /** Copies a host stream handle directly to `target`; returns bytes copied or `-1` on error. */
    public static native long copyStream(int handle, Path target, boolean replaceExisting);

    /** Opens a ZIP archive backed by `streamHandle`; returns a zip handle `>= 0` or `-1`. */
    public static native int openZip(int streamHandle);

    /** Advances to the next ZIP entry and returns its name, or `null` at end of archive. */
    public static native String nextZipEntry(int zipHandle);

    /** Whether the current entry of `zipHandle` is a directory. */
    public static native boolean zipEntryIsDirectory(int zipHandle);

    /** Reads up to `maxBytes` from the current ZIP entry as chars 0-255; `""` on EOF. */
    public static native String readZipChunk(int zipHandle, int maxBytes);

    /** Extracts the current ZIP entry directly to `target`; returns bytes copied or `-1`. */
    public static native long copyZipEntry(int zipHandle, Path target, boolean replaceExisting);

    /** Closes a ZIP handle. */
    public static native void closeZip(int zipHandle);
}
