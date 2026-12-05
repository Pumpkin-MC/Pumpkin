/*
 * See `Reader.java`: a file read as UTF-8, the JDK's default charset, as `InputStreamReader`
 * over `FileInputStream`.
 */
package java.io;

public class FileReader extends InputStreamReader {
    public FileReader(File file) throws FileNotFoundException, UnsupportedEncodingException {
        super(new FileInputStream(file), "UTF-8");
    }

    public FileReader(String name) throws FileNotFoundException, UnsupportedEncodingException {
        this(new File(name));
    }
}
