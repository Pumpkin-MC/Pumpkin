/*
 * Minimal `java.awt.Color` model for the general AOT compiler: stores the packed ARGB `value`
 * and exposes component getters so adapters like `LiteralHexColorAdapter` and classes loading
 * `Color.class` initialize and serialize/deserialize colors without touching AWT.
 * Compiled into `jdk/library/` by:
 *   javac --release 25 --patch-module java.desktop=src/aot/jdk -d <out> <file>
 */
package java.awt;

public class Color {
    private final int value;

    public Color(int rgb) {
        this.value = 0xFF000000 | rgb;
    }

    public Color(int rgba, boolean hasalpha) {
        this.value = hasalpha ? rgba : (0xFF000000 | rgba);
    }

    public Color(int r, int g, int b) {
        this(r, g, b, 255);
    }

    public Color(int r, int g, int b, int a) {
        this.value = ((a & 0xFF) << 24)
            | ((r & 0xFF) << 16)
            | ((g & 0xFF) << 8)
            | (b & 0xFF);
    }

    public int getRGB() {
        return value;
    }

    public int getRed() {
        return (value >> 16) & 0xFF;
    }

    public int getGreen() {
        return (value >> 8) & 0xFF;
    }

    public int getBlue() {
        return value & 0xFF;
    }

    public int getAlpha() {
        return (value >> 24) & 0xFF;
    }

    @Override
    public int hashCode() {
        return value;
    }

    @Override
    public boolean equals(Object obj) {
        return obj instanceof Color other && other.value == this.value;
    }
}
