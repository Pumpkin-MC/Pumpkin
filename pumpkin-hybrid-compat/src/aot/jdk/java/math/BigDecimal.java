/*
 * `java.math.BigDecimal` as the general frontend models it, for DataFixerUpper's `JsonOps`: it
 * tells whether a JSON number is a whole `long`. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 * shortcut: no arithmetic, and a decimal text keeps a `double`'s precision; add the digits when
 * a mod calculates with it.
 */
package java.math;

public final class BigDecimal extends Number {
    private final String text;

    public BigDecimal(String text) {
        Double.parseDouble(text);
        this.text = text;
    }

    public long longValueExact() {
        if (text.indexOf('.') < 0 && text.indexOf('e') < 0 && text.indexOf('E') < 0) {
            try {
                return Long.parseLong(text);
            } catch (NumberFormatException tooBig) {
                throw new ArithmeticException("Overflow");
            }
        }
        double value = Double.parseDouble(text);
        long whole = (long) value;
        if (whole != value || whole == Long.MAX_VALUE) {
            throw new ArithmeticException("Rounding necessary");
        }
        return whole;
    }

    @Override
    public int intValue() {
        return (int) longValue();
    }

    @Override
    public long longValue() {
        return (long) doubleValue();
    }

    @Override
    public float floatValue() {
        return (float) doubleValue();
    }

    @Override
    public double doubleValue() {
        return Double.parseDouble(text);
    }

    @Override
    public String toString() {
        return text;
    }
}
