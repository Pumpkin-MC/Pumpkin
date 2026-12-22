/*
 * `String.format(format, args)` and `format.formatted(args)` in a mod's classes
 * (`mixins::string_formats`): `%s` (`String.valueOf`), `%d` of integral boxes, `%f` and `%.Nf`
 * of `Double` and `Float`, `%%` and `%n`, as `java.util.Formatter` writes them. A decimal is
 * rounded half up from its `Double.toString` digits (a float's as a double), as `Formatter`
 * does from its own. Any other conversion, flag or width is unsupported.
 * shortcut: `Formatter` takes its digits from `FloatingDecimal`, which a few doubles give longer
 * than the shortest ones `toString` has since JDK 19 (none in 3M random cases against the JDK);
 * model `FloatingDecimal` if a mod's output shows one.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/Formats.java
 */
package pumpkin.library;

public final class Formats {
    private Formats() {}

    /** `String.format(locale, format, args)`: Minecraft gives `Locale.ROOT`, whose digits these are. */
    public static String format(java.util.Locale locale, String format, Object[] args) {
        return format(format, args);
    }

    public static String format(String format, Object[] args) {
        StringBuilder out = new StringBuilder();
        int next = 0;
        int length = format.length();
        for (int i = 0; i < length; i++) {
            char c = format.charAt(i);
            if (c != '%') {
                out.append(c);
                continue;
            }
            if (++i == length) {
                return unknown(format);
            }
            c = format.charAt(i);
            if (c == '%') {
                out.append('%');
                continue;
            }
            if (c == 'n') {
                out.append('\n');
                continue;
            }
            int precision = -1;
            if (c == '.') {
                precision = 0;
                int digits = 0;
                while (++i < length && (c = format.charAt(i)) >= '0' && c <= '9') {
                    precision = precision * 10 + (c - '0');
                    digits++;
                }
                if (digits == 0 || i == length) {
                    return unknown(format);
                }
            }
            if (args == null || next >= args.length) {
                return unknown(format);
            }
            Object arg = args[next++];
            if (c == 's' && precision < 0) {
                out.append(String.valueOf(arg));
            } else if (c == 'd' && precision < 0
                    && (arg == null || arg instanceof Integer || arg instanceof Long
                            || arg instanceof Short || arg instanceof Byte)) {
                out.append(String.valueOf(arg));
            } else if (c == 'f' && arg == null) {
                out.append("null");
            } else if (c == 'f' && arg instanceof Double) {
                out.append(fixed(Double.toString((Double) arg), precision < 0 ? 6 : precision));
            } else if (c == 'f' && arg instanceof Float) {
                // As `Formatter`, from the float's double.
                out.append(fixed(Double.toString((double) (Float) arg), precision < 0 ? 6 : precision));
            } else {
                return unknown(format);
            }
        }
        return out.toString();
    }

    /** `repr`, a `toString` of a decimal, with `precision` digits after the point, half up. */
    static String fixed(String repr, int precision) {
        if (repr.equals("NaN") || repr.endsWith("Infinity")) {
            return repr;
        }
        boolean negative = repr.charAt(0) == '-';
        String text = negative ? repr.substring(1) : repr;
        int exponent = 0;
        int e = text.indexOf('E');
        if (e >= 0) {
            exponent = Integer.parseInt(text.substring(e + 1));
            text = text.substring(0, e);
        }
        int dot = text.indexOf('.');
        String digits = text.substring(0, dot) + text.substring(dot + 1);
        // The point sits after `point` digits.
        int point = dot + exponent;
        while (point < 1) {
            digits = "0" + digits;
            point++;
        }
        int keep = point + precision;
        while (digits.length() < keep + 1) {
            digits = digits + "0";
        }
        // The kept digits after a slot for a carry.
        char[] kept = new char[keep + 1];
        kept[0] = '0';
        for (int i = 0; i < keep; i++) {
            kept[i + 1] = digits.charAt(i);
        }
        if (digits.charAt(keep) >= '5') {
            int at = keep;
            while (kept[at] == '9') {
                kept[at] = '0';
                at--;
            }
            kept[at]++;
        }
        int start = 0;
        while (start < point && kept[start] == '0') {
            start++;
        }
        StringBuilder out = new StringBuilder();
        if (negative) {
            out.append('-');
        }
        for (int i = start; i <= point; i++) {
            out.append(kept[i]);
        }
        if (precision > 0) {
            out.append('.');
            for (int i = point + 1; i <= keep; i++) {
                out.append(kept[i]);
            }
        }
        return out.toString();
    }

    /** A conversion this does not write: no body, so unsupported. */
    private static native String unknown(String format);
}
