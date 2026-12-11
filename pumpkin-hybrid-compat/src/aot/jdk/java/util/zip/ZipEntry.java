/* See `Reader.java`: ZIP entry metadata for `ZipInputStream`. */
package java.util.zip;

public class ZipEntry {
    private final String name;
    private final boolean directory;

    public ZipEntry(String name) {
        this(name, name != null && name.endsWith("/"));
    }

    public ZipEntry(String name, boolean directory) {
        if (name == null) {
            throw new NullPointerException("name is null");
        }
        this.name = name;
        this.directory = directory;
    }

    public String getName() {
        return name;
    }

    public boolean isDirectory() {
        return directory;
    }

    @Override
    public String toString() {
        return name;
    }
}
