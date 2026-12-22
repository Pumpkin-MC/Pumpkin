/* See `Writer.java`: a writer whose failures `checkError` tells, instead of throwing them. */
package java.io;

public class PrintWriter extends Writer {
    protected Writer out;
    private final boolean flushes;
    private boolean failed;

    public PrintWriter(Writer out) {
        this(out, false);
    }

    public PrintWriter(Writer out, boolean flushes) {
        if (out == null) {
            throw new NullPointerException();
        }
        this.out = out;
        this.flushes = flushes;
    }

    public PrintWriter(OutputStream out) throws IOException {
        this(new OutputStreamWriter(out, "UTF-8"), false);
    }

    public PrintWriter(File file) throws IOException {
        this(new FileWriter(file), false);
    }

    public PrintWriter(String name) throws IOException {
        this(new FileWriter(name), false);
    }

    @Override
    public void write(char[] buffer, int offset, int length) {
        try {
            out.write(buffer, offset, length);
        } catch (IOException e) {
            failed = true;
        }
    }

    @Override
    public void write(int c) {
        try {
            out.write(c);
        } catch (IOException e) {
            failed = true;
        }
    }

    @Override
    public void write(String text) {
        try {
            out.write(text);
        } catch (IOException e) {
            failed = true;
        }
    }

    @Override
    public void flush() {
        try {
            out.flush();
        } catch (IOException e) {
            failed = true;
        }
    }

    @Override
    public void close() {
        try {
            out.close();
        } catch (IOException e) {
            failed = true;
        }
    }

    public boolean checkError() {
        flush();
        return failed;
    }

    public void print(String text) {
        write(String.valueOf(text));
    }

    public void print(Object value) {
        write(String.valueOf(value));
    }

    public void print(int value) {
        write(String.valueOf(value));
    }

    public void print(char value) {
        write(value);
    }

    public void println() {
        write("\n");
        if (flushes) {
            flush();
        }
    }

    public void println(String text) {
        print(text);
        println();
    }

    public void println(Object value) {
        print(value);
        println();
    }
}
