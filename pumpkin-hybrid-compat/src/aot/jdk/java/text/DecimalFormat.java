/*
 * The general frontend's `java.text.DecimalFormat`, for the pattern "0" with English symbols:
 * `format(double)` with a maximum of fraction digits, rounded HALF_EVEN over the shortest
 * digits of `Double.toString`, as the JDK's `DigitList` rounds. A tie the JDK settles with the
 * double's exact value, which those digits do not give, is refused. Any other pattern, symbol
 * set or setting is refused too. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.text;

public class DecimalFormat {
    private int maximumFractionDigits;

    public DecimalFormat(String pattern) {
        this(pattern, DecimalFormatSymbols.getInstance(java.util.Locale.US));
    }

    public DecimalFormat(String pattern, DecimalFormatSymbols symbols) {
        int fraction = parsePattern(pattern);
        if (fraction < 0 || symbols == null) {
            refuse();
        } else {
            this.maximumFractionDigits = fraction;
        }
    }

    private static int parsePattern(String pattern) {
        if ("0".equals(pattern) || "#".equals(pattern)) {
            return 0;
        }
        if (pattern == null || pattern.length() < 3 || pattern.charAt(1) != '.') {
            return -1;
        }
        char lead = pattern.charAt(0);
        if (lead != '#' && lead != '0') {
            return -1;
        }
        for (int i = 2; i < pattern.length(); i++) {
            if (pattern.charAt(i) != '#') {
                return -1;
            }
        }
        return pattern.length() - 2;
    }

    public final String format(Object value) {
        if (value instanceof Number number) {
            return format(number.doubleValue());
        }
        throw new IllegalArgumentException("Cannot format given Object as a Number");
    }

    private static void refuse() {
        // Unmodelled: the call reports `UNSUPPORTED`.
        Runtime.getRuntime();
    }

    public void setMaximumFractionDigits(int digits) {
        maximumFractionDigits = Math.max(0, Math.min(digits, 340));
    }

    public final String format(double value) {
        if (Double.isNaN(value)) {
            return "NaN";
        }
        boolean negative = value < 0 || (value == 0 && 1 / value < 0);
        if (Double.isInfinite(value)) {
            return negative ? "-∞" : "∞";
        }
        // From 1e15 up the JDK's `DigitList` takes `FloatingDecimal`'s digits, which may be
        // longer than `Double.toString`'s.
        if (Math.abs(value) >= 1e15) {
            refuse();
        }
        // The shortest digits and where the point goes: value = 0.d1d2... * 10^point.
        String text = Double.toString(Math.abs(value));
        int exponent = 0;
        int e = text.indexOf('E');
        if (e >= 0) {
            exponent = Integer.parseInt(text.substring(e + 1));
            text = text.substring(0, e);
        }
        int dot = text.indexOf('.');
        String digits = text.substring(0, dot) + text.substring(dot + 1);
        int point = dot + exponent;
        int lead = 0;
        while (lead < digits.length() - 1 && digits.charAt(lead) == '0') {
            lead++;
            point--;
        }
        digits = digits.substring(lead);
        int end = digits.length();
        while (end > 1 && digits.charAt(end - 1) == '0') {
            end--;
        }
        digits = digits.substring(0, end);
        if (digits.equals("0")) {
            point = 0;
        }
        // Keep the digits down to the last fraction digit allowed, then round HALF_EVEN.
        int keep = point + maximumFractionDigits;
        StringBuilder kept = new StringBuilder();
        if (keep < digits.length()) {
            int cut = Math.max(keep, 0);
            for (int i = 0; i < cut; i++) {
                kept.append(digits.charAt(i));
            }
            boolean up;
            if (keep < 0) {
                up = false;
            } else {
                char next = digits.charAt(keep);
                boolean rest = keep + 1 < digits.length();
                if (next > '5' || (next == '5' && rest)) {
                    up = true;
                } else if (next < '5') {
                    up = false;
                } else {
                    // A tie in the shortest digits: the JDK compares with the exact value, the
                    // same only when the digits are the double itself.
                    if (!exact(digits, point)) {
                        refuse();
                    }
                    up = cut > 0 && (kept.charAt(cut - 1) - '0') % 2 == 1;
                }
            }
            if (up) {
                // The carry, rebuilt with appends: the trailing nines become zeros.
                String before = kept.toString();
                int i = before.length() - 1;
                while (i >= 0 && before.charAt(i) == '9') {
                    i--;
                }
                kept = new StringBuilder();
                if (i < 0) {
                    kept.append('1');
                    point++;
                } else {
                    kept.append(before.substring(0, i));
                    kept.append((char) (before.charAt(i) + 1));
                }
                for (int zero = i + 1; zero < before.length(); zero++) {
                    kept.append('0');
                }
                if (keep < 0) {
                    point = keep + 1;
                }
            }
            digits = kept.toString();
        }
        // Lay the digits out around the point, without trailing fraction zeros.
        StringBuilder out = new StringBuilder();
        if (negative) {
            out.append('-');
        }
        if (point <= 0) {
            out.append('0');
        } else {
            for (int i = 0; i < point; i++) {
                out.append(i < digits.length() ? digits.charAt(i) : '0');
            }
        }
        StringBuilder fraction = new StringBuilder();
        for (int i = 0; i < -point; i++) {
            fraction.append('0');
        }
        for (int i = Math.max(point, 0); i < digits.length(); i++) {
            fraction.append(digits.charAt(i));
        }
        int last = fraction.length();
        while (last > 0 && fraction.charAt(last - 1) == '0') {
            last--;
        }
        if (last > 0) {
            out.append('.').append(fraction.toString().substring(0, last));
        }
        return out.toString();
    }

    /** Whether 0.digits * 10^point is a double exactly: its numerator holds 5^k. */
    private static boolean exact(String digits, int point) {
        int scale = digits.length() - point;
        if (scale <= 0) {
            return true;
        }
        if (digits.length() > 18 || scale > 27) {
            return false;
        }
        long numerator = Long.parseLong(digits);
        long five = 1;
        for (int i = 0; i < scale; i++) {
            five *= 5;
        }
        return numerator % five == 0;
    }
}
