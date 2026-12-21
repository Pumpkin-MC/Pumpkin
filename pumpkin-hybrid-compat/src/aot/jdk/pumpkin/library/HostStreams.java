/*
 * Targets for compiler rewrites of `Class.getResourceAsStream` and `Files.copy(InputStream, ...)`.
 * Compiled into `library/`.
 */
package pumpkin.library;

import java.io.BufferedReader;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.file.CopyOption;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.zip.ZipInputStream;

public final class HostStreams {
    private HostStreams() {}

    public static InputStream openHandle(int handle) {
        return handle < 0 ? null : new HostInputStream(handle);
    }

    public static BufferedReader openReader(int handle) {
        return handle < 0 ? null : new BufferedReader(new InputStreamReader(new HostInputStream(handle)));
    }

    public static Map<Object, Object> newLinkedHashMap() {
        return new LinkedHashMap<>();
    }

    public static Object mapPut(Map<Object, Object> map, Object key, Object value) {
        return map.put(key, value);
    }

    public static InputStream getResourceAsStream(Class<?> owner, String path) {
        if (path == null) {
            throw new NullPointerException("name is null");
        }
        int handle = HostFiles.openResource(owner.getName(), path);
        return handle < 0 ? null : new HostInputStream(handle);
    }

    public static long copy(InputStream in, Path target, CopyOption... options) throws IOException {
        if (in == null || target == null) {
            throw new NullPointerException();
        }
        boolean replace = false;
        if (options != null) {
            for (int i = 0; i < options.length; i++) {
                if (options[i] == StandardCopyOption.REPLACE_EXISTING) {
                    replace = true;
                }
            }
        }
        long copied;
        if (in instanceof HostInputStream host) {
            copied = HostFiles.copyStream(host.hostHandle(), target, replace);
        } else if (in instanceof FileInputStream file) {
            copied = HostFiles.copyStream(file.pumpkinHandle(), target, replace);
        } else if (in instanceof ZipInputStream zip) {
            copied = HostFiles.copyZipEntry(zip.pumpkinZipHandle(), target, replace);
        } else {
            // Unmodelled InputStream implementation: report UNSUPPORTED.
            Runtime.getRuntime();
            return 0;
        }
        if (copied < 0) {
            throw new IOException("copy failed");
        }
        return copied;
    }
}
