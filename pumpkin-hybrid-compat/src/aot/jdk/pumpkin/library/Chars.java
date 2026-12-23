/*
 * Character/String/Number helpers for a mod's classes (`general_mixins::char_calls`):
 * `Character` ASCII classifiers/case conversions, `String.join` / `regionMatches` / `getChars`,
 * `StringBuilder.append(CharSequence[, int, int])`, `Integer`/`Long` radix & unsigned math,
 * and `Float.min`. Compiled into `library/` by:
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/Chars.java
 */
package pumpkin.library;

import java.nio.charset.Charset;
import java.util.Objects;

public final class Chars {
    private Chars() {}

    /** Unicode's space, line and paragraph separators but the no-break ones, and the ASCII controls Java counts. */
    public static boolean isWhitespace(char c) {
        return (c >= 9 && c <= 13)
                || (c >= 0x1C && c <= 0x20)
                || c == 0x1680
                || (c >= 0x2000 && c <= 0x2006)
                || (c >= 0x2008 && c <= 0x200A)
                || c == 0x2028
                || c == 0x2029
                || c == 0x205F
                || c == 0x3000;
    }

    /** `String.getBytes(Charset)`. shortcut: UTF-8 only, others when a mod writes them. */
    public static byte[] getBytes(String text, Charset charset) {
        if (!charset.name().equals("UTF-8")) {
            throw new UnsupportedOperationException(charset.name());
        }
        byte[] out = new byte[text.length() * 3];
        int size = 0;
        for (int i = 0; i < text.length(); i++) {
            int c = text.charAt(i);
            if (c >= 0xD800 && c < 0xE000) {
                int low = c < 0xDC00 && i + 1 < text.length() ? text.charAt(i + 1) : 0;
                if (low >= 0xDC00 && low < 0xE000) {
                    c = 0x10000 + ((c - 0xD800) << 10) + low - 0xDC00;
                    i++;
                } else {
                    c = '?';
                }
            }
            if (c < 0x80) {
                out[size++] = (byte) c;
                continue;
            }
            if (c < 0x800) {
                out[size++] = (byte) (0xC0 | c >> 6);
            } else {
                if (c < 0x10000) {
                    out[size++] = (byte) (0xE0 | c >> 12);
                } else {
                    out[size++] = (byte) (0xF0 | c >> 18);
                    out[size++] = (byte) (0x80 | c >> 12 & 63);
                }
                out[size++] = (byte) (0x80 | c >> 6 & 63);
            }
            out[size++] = (byte) (0x80 | c & 63);
        }
        byte[] bytes = new byte[size];
        for (int i = 0; i < size; i++) {
            bytes[i] = out[i];
        }
        return bytes;
    }

    public static char toLowerCase(char c) {
        if (c >= 'A' && c <= 'Z') {
            return (char) (c + 32);
        }
        return c;
    }

    public static char toUpperCase(char c) {
        if (c >= 'a' && c <= 'z') {
            return (char) (c - 32);
        }
        return c;
    }

    public static char toTitleCase(char c) {
        return toUpperCase(c);
    }

    public static boolean isDigit(char c) {
        return c >= '0' && c <= '9';
    }

    public static boolean isUpperCase(char c) {
        return c >= 'A' && c <= 'Z';
    }

    public static boolean isLowerCase(char c) {
        return c >= 'a' && c <= 'z';
    }

    public static boolean isTitleCase(char c) {
        return false;
    }

    public static boolean isLetter(char c) {
        return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z');
    }

    public static boolean isLetterOrDigit(char c) {
        return isLetter(c) || isDigit(c);
    }

    public static boolean isJavaIdentifierStart(char c) {
        return isLetter(c) || c == '_' || c == '$';
    }

    public static boolean isJavaIdentifierPart(char c) {
        return isLetterOrDigit(c) || c == '_' || c == '$';
    }

    public static boolean isISOControl(char c) {
        return c <= 0x1F || (c >= 0x7F && c <= 0x9F);
    }

    /** `Object.toString`, as `super.toString()` runs it: the class's name and `hashCode()` in hex. */
    public static String objectString(Object o) {
        return o.getClass().getName() + "@" + hex(o.hashCode());
    }

    public static String toHexString(int value) {
        return hex(value);
    }

    /** `Integer.toHexString`: the unsigned value in lowercase hex. */
    public static String hex(int value) {
        if (value == 0) {
            return "0";
        }
        StringBuilder reversed = new StringBuilder();
        long rest = value & 0xFFFFFFFFL;
        while (rest != 0) {
            int digit = (int) (rest & 15);
            reversed.append((char) (digit < 10 ? '0' + digit : 'a' + digit - 10));
            rest >>>= 4;
        }
        StringBuilder out = new StringBuilder();
        for (int i = reversed.length() - 1; i >= 0; i--) {
            out.append(reversed.charAt(i));
        }
        return out.toString();
    }

    public static String intToStringRadix(int i, int radix) {
        if (radix < 2 || radix > 36) {
            radix = 10;
        }
        if (radix == 10) {
            return Integer.toString(i);
        }
        return longToStringRadix(i, radix);
    }

    public static String longToStringRadix(long i, int radix) {
        if (radix < 2 || radix > 36) {
            radix = 10;
        }
        if (radix == 10) {
            return Long.toString(i);
        }
        if (i == 0) {
            return "0";
        }
        boolean negative = i < 0;
        long val = negative ? i : -i;
        StringBuilder reversed = new StringBuilder();
        while (val <= -radix) {
            int digit = (int) (-(val % radix));
            reversed.append((char) (digit < 10 ? '0' + digit : 'a' + digit - 10));
            val /= radix;
        }
        int last = (int) (-val);
        reversed.append((char) (last < 10 ? '0' + last : 'a' + last - 10));
        if (negative) {
            reversed.append('-');
        }
        StringBuilder out = new StringBuilder();
        for (int idx = reversed.length() - 1; idx >= 0; idx--) {
            out.append(reversed.charAt(idx));
        }
        return out.toString();
    }

    private static int digitOf(char c, int radix) {
        int d = -1;
        if (c >= '0' && c <= '9') {
            d = c - '0';
        } else if (c >= 'a' && c <= 'z') {
            d = c - 'a' + 10;
        } else if (c >= 'A' && c <= 'Z') {
            d = c - 'A' + 10;
        }
        return d < radix ? d : -1;
    }

    public static long parseLongRadix(String s, int radix) {
        if (s == null || radix < 2 || radix > 36) {
            throw new NumberFormatException();
        }
        int len = s.length();
        if (len == 0) {
            throw new NumberFormatException();
        }
        boolean negative = false;
        int i = 0;
        long limit = -Long.MAX_VALUE;
        char first = s.charAt(0);
        if (first < '0') {
            if (first == '-') {
                negative = true;
                limit = Long.MIN_VALUE;
            } else if (first != '+') {
                throw new NumberFormatException();
            }
            if (len == 1) {
                throw new NumberFormatException();
            }
            i = 1;
        }
        long multmin = limit / radix;
        long result = 0;
        while (i < len) {
            int digit = digitOf(s.charAt(i++), radix);
            if (digit < 0 || result < multmin) {
                throw new NumberFormatException();
            }
            result *= radix;
            if (result < limit + digit) {
                throw new NumberFormatException();
            }
            result -= digit;
        }
        return negative ? result : -result;
    }

    public static int divideUnsignedInt(int dividend, int divisor) {
        return (int) ((dividend & 0xFFFFFFFFL) / (divisor & 0xFFFFFFFFL));
    }

    public static int remainderUnsignedInt(int dividend, int divisor) {
        return (int) ((dividend & 0xFFFFFFFFL) % (divisor & 0xFFFFFFFFL));
    }

    public static long divideUnsignedLong(long dividend, long divisor) {
        if (divisor < 0) {
            return Long.compareUnsigned(dividend, divisor) < 0 ? 0L : 1L;
        }
        if (dividend >= 0) {
            return dividend / divisor;
        }
        long quotient = ((dividend >>> 1) / divisor) << 1;
        long rem = dividend - quotient * divisor;
        return quotient + (Long.compareUnsigned(rem, divisor) >= 0 ? 1L : 0L);
    }

    public static long remainderUnsignedLong(long dividend, long divisor) {
        if (dividend >= 0 && divisor >= 0) {
            return dividend % divisor;
        }
        if (Long.compareUnsigned(dividend, divisor) < 0) {
            return dividend;
        }
        return dividend - divideUnsignedLong(dividend, divisor) * divisor;
    }

    public static float floatMin(float a, float b) {
        if (a != a) {
            return a;
        }
        if (a == 0.0f && b == 0.0f && Float.floatToRawIntBits(b) == 0x80000000) {
            return b;
        }
        return (a <= b) ? a : b;
    }

    private static String text(CharSequence value) {
        return String.valueOf((Object) value);
    }

    public static String join(CharSequence delimiter, Iterable<?> elements) {
        Objects.requireNonNull(delimiter);
        Objects.requireNonNull(elements);
        String between = text(delimiter);
        StringBuilder out = new StringBuilder();
        boolean first = true;
        for (Object element : elements) {
            if (!first) {
                out.append(between);
            }
            first = false;
            out.append(String.valueOf(element));
        }
        return out.toString();
    }

    public static String join(CharSequence delimiter, CharSequence... elements) {
        Objects.requireNonNull(delimiter);
        Objects.requireNonNull(elements);
        String between = text(delimiter);
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < elements.length; i++) {
            if (i > 0) {
                out.append(between);
            }
            out.append(text(elements[i]));
        }
        return out.toString();
    }

    public static StringBuilder appendCharSeq(StringBuilder sb, CharSequence s) {
        Objects.requireNonNull(sb);
        if (s == null) {
            return sb.append("null");
        }
        return sb.append(charSeqToString(s));
    }

    public static StringBuilder appendCharSeqRange(StringBuilder sb, CharSequence s, int start, int end) {
        Objects.requireNonNull(sb);
        if (s == null) {
            s = "null";
        }
        int len = charSeqLength(s);
        if (start < 0 || start > end || end > len) {
            throw new IndexOutOfBoundsException();
        }
        for (int i = start; i < end; i++) {
            sb.append(charSeqCharAt(s, i));
        }
        return sb;
    }

    public static boolean regionMatches(String s, int toffset, String other, int ooffset, int len) {
        return regionMatchesIgnoreCase(s, false, toffset, other, ooffset, len);
    }

    public static boolean regionMatchesIgnoreCase(
            String s, boolean ignoreCase, int toffset, String other, int ooffset, int len) {
        Objects.requireNonNull(s);
        if (ooffset < 0 || toffset < 0
                || (long) toffset > (long) s.length() - len
                || (long) ooffset > (long) other.length() - len) {
            return false;
        }
        int ta = toffset;
        int pa = ooffset;
        int n = len;
        while (n-- > 0) {
            char c1 = s.charAt(ta++);
            char c2 = other.charAt(pa++);
            if (c1 == c2) {
                continue;
            }
            if (ignoreCase && toLowerCase(toUpperCase(c1)) == toLowerCase(toUpperCase(c2))) {
                continue;
            }
            return false;
        }
        return true;
    }

    public static void getChars(String s, int srcBegin, int srcEnd, char[] dst, int dstBegin) {
        Objects.requireNonNull(s);
        if (srcBegin < 0 || srcEnd > s.length() || srcBegin > srcEnd) {
            throw new StringIndexOutOfBoundsException();
        }
        if (dstBegin < 0 || dstBegin + (srcEnd - srcBegin) > dst.length) {
            throw new IndexOutOfBoundsException();
        }
        for (int i = srcBegin; i < srcEnd; i++) {
            dst[dstBegin + (i - srcBegin)] = s.charAt(i);
        }
    }

    public static Appendable appendAppendable(Appendable target, CharSequence csq) throws java.io.IOException {
        if (target == null) {
            throw new NullPointerException();
        }
        if (target instanceof StringBuilder sb) {
            return appendCharSeq(sb, csq);
        }
        return target.append(csq);
    }

    public static Appendable appendAppendable(Appendable target, CharSequence csq, int start, int end)
            throws java.io.IOException {
        if (target == null) {
            throw new NullPointerException();
        }
        if (target instanceof StringBuilder sb) {
            return appendCharSeqRange(sb, csq, start, end);
        }
        return target.append(csq, start, end);
    }

    public static Appendable appendAppendable(Appendable target, char c) throws java.io.IOException {
        if (target == null) {
            throw new NullPointerException();
        }
        if (target instanceof StringBuilder sb) {
            return sb.append(c);
        }
        return target.append(c);
    }

    public static int charSeqLength(CharSequence s) {
        Objects.requireNonNull(s);
        if (s instanceof String str) {
            return str.length();
        }
        if (s instanceof StringBuilder sb) {
            return sb.length();
        }
        return charSeqToString(s).length();
    }

    public static char charSeqCharAt(CharSequence s, int index) {
        Objects.requireNonNull(s);
        if (s instanceof String str) {
            return str.charAt(index);
        }
        if (s instanceof StringBuilder sb) {
            return sb.charAt(index);
        }
        return charSeqToString(s).charAt(index);
    }

    public static CharSequence charSeqSubSequence(CharSequence s, int start, int end) {
        Objects.requireNonNull(s);
        if (s instanceof String str) {
            return str.substring(start, end);
        }
        if (s instanceof StringBuilder sb) {
            return sb.substring(start, end);
        }
        return charSeqToString(s).substring(start, end);
    }

    public static boolean charSeqIsEmpty(CharSequence s) {
        return charSeqLength(s) == 0;
    }

    public static String charSeqToString(CharSequence s) {
        Objects.requireNonNull(s);
        return ((Object) s).toString();
    }

    public static int digit(int ch, int radix) {
        if (radix < 2 || radix > 36) {
            return -1;
        }
        int d = -1;
        if (ch >= '0' && ch <= '9') {
            d = ch - '0';
        } else if (ch >= 'a' && ch <= 'z') {
            d = ch - 'a' + 10;
        } else if (ch >= 'A' && ch <= 'Z') {
            d = ch - 'A' + 10;
        } else if (ch >= 0xFF10 && ch <= 0xFF19) {
            d = ch - 0xFF10;
        } else if (ch >= 0xFF21 && ch <= 0xFF3A) {
            d = ch - 0xFF21 + 10;
        } else if (ch >= 0xFF41 && ch <= 0xFF5A) {
            d = ch - 0xFF41 + 10;
        }
        return (d >= 0 && d < radix) ? d : -1;
    }

    public static int digitChar(char ch, int radix) {
        return digit((int) ch, radix);
    }

    public static boolean isSpaceChar(char c) {
        return c == ' '
                || c == 0x00A0
                || c == 0x1680
                || (c >= 0x2000 && c <= 0x200A)
                || c == 0x2028
                || c == 0x2029
                || c == 0x202F
                || c == 0x205F
                || c == 0x3000;
    }

    public static boolean isDefined(char c) {
        return c != 0xFFFF && c != 0xFFFE;
    }

    public static boolean isHighSurrogate(char c) {
        return c >= '\uD800' && c <= '\uDBFF';
    }

    public static boolean isLowSurrogate(char c) {
        return c >= '\uDC00' && c <= '\uDFFF';
    }

    public static boolean isSurrogate(char c) {
        return c >= '\uD800' && c <= '\uDFFF';
    }

    public static boolean isIdentifierIgnorable(char c) {
        return (c <= 0x0008)
                || (c >= 0x000E && c <= 0x001B)
                || (c >= 0x007F && c <= 0x009F)
                || (c >= 0x200B && c <= 0x200F)
                || (c >= 0x202A && c <= 0x202E)
                || c == 0xFEFF;
    }

    public static short parseShort(String s) {
        return parseShortRadix(s, 10);
    }

    public static short parseShortRadix(String s, int radix) {
        long val = parseLongRadix(s, radix);
        if (val < Short.MIN_VALUE || val > Short.MAX_VALUE) {
            throw new NumberFormatException();
        }
        return (short) val;
    }

    public static byte parseByte(String s) {
        return parseByteRadix(s, 10);
    }

    public static byte parseByteRadix(String s, int radix) {
        long val = parseLongRadix(s, radix);
        if (val < Byte.MIN_VALUE || val > Byte.MAX_VALUE) {
            throw new NumberFormatException();
        }
        return (byte) val;
    }

    public static boolean objectEquals(Object a, Object b) {
        return a == b;
    }

    public static int compareBoolean(boolean x, boolean y) {
        return (x == y) ? 0 : (x ? 1 : -1);
    }
}
