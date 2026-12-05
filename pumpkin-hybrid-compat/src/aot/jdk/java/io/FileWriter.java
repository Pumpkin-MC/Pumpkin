/*
 * See `Writer.java`: a file written as UTF-8, the JDK's default charset, as `OutputStreamWriter`
 * over `FileOutputStream`.
 */
package java.io;

public class FileWriter extends OutputStreamWriter {
    public FileWriter(File file) throws IOException {
        super(new FileOutputStream(file), "UTF-8");
    }

    public FileWriter(String name) throws IOException {
        this(new File(name));
    }
}
