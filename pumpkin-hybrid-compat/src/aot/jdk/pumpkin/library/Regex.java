/*
 * `java.util.regex.Pattern` for a mod's classes: `Pattern`'s and `Matcher`'s calls become calls
 * to `Regex` and `RegexMatcher`, and `String.replaceFirst`/`replaceAll`/`matches` to the
 * statics here. A backtracking matcher that tries alternatives and repetitions in Java's order,
 * so it finds the match Java finds, over the syntax mods' patterns use: literals and escapes,
 * `.`, classes with ranges and `\d \w \s` (and their negations), `\R`, groups (numbered, named and
 * `(?:`), `|`, `* + ? {n} {n,} {n,m}` greedy and lazy, `^` and `$` without flags, and the
 * `LITERAL` flag. Anything else (other flags, lookaround, back references, possessive
 * quantifiers, a syntax error) is unsupported rather than matched differently.
 * Compiled into `library/` by
 *   javac --release 25 -d <out> src/aot/jdk/pumpkin/library/Regex.java src/aot/jdk/pumpkin/library/RegexMatcher.java src/aot/jdk/pumpkin/library/RegexNode.java
 */
package pumpkin.library;

import java.util.ArrayList;

public final class Regex {
    final String source;
    final RegexNode root;
    final int groups;
    final ArrayList<String> names;
    final ArrayList<Integer> numbers;

    private int at;
    private int count;

    private Regex(String source, int flags) {
        this.source = source;
        this.names = new ArrayList<>();
        this.numbers = new ArrayList<>();
        if (flags == 16) {
            RegexNode sequence = RegexNode.of(RegexNode.SEQ);
            for (int i = 0; i < source.length(); i++) {
                sequence.add(RegexNode.character(source.charAt(i)));
            }
            this.root = sequence;
        } else if (flags == 0) {
            this.root = alternation();
            if (at != source.length()) {
                unsupported();
            }
        } else {
            this.root = unsupported();
        }
        this.groups = count;
    }

    /**
     * `Pattern.quote(s)`: a regex that matches `s` literally, each character that is not a
     * letter or a digit escaped.
     * shortcut: the JDK writes `\Q...\E`, which the parser here does not read; the text of the
     * quoted regex differs, its matches do not.
     */
    public static String quote(String s) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            boolean plain = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c > 127;
            if (!plain) {
                out.append('\\');
            }
            out.append(c);
        }
        return out.toString();
    }

    public static Regex compile(String regex) {
        return new Regex(regex, 0);
    }

    public static Regex compile(String regex, int flags) {
        return new Regex(regex, flags);
    }

    /** Over a string; any other `CharSequence` is unsupported. */
    public static RegexMatcher matcher(Regex pattern, CharSequence input) {
        if (input instanceof String text) {
            return new RegexMatcher(pattern, text);
        }
        if (input == null) {
            throw new NullPointerException();
        }
        unsupported();
        return null;
    }

    public static String pattern(Regex pattern) {
        return pattern.source;
    }

    public static String toString(Regex pattern) {
        return pattern.source;
    }

    /** `String.split(regex)` and `split(regex, limit)` of a pattern that is no literal. */
    public static String[] split(String input, String regex) {
        return splitText(compile(regex), input, 0);
    }

    public static String[] split(String input, String regex, int limit) {
        return splitText(compile(regex), input, limit);
    }

    /**
     * `Pattern.split(input)` and `split(input, limit)`.
     * shortcut: the input must be a `String`, the frontend has no other `CharSequence.toString`.
     */
    public static String[] split(Regex pattern, CharSequence input) {
        return splitText(pattern, (String) input, 0);
    }

    public static String[] split(Regex pattern, CharSequence input, int limit) {
        return splitText(pattern, (String) input, limit);
    }

    /** As the JDK's `Pattern.split`. */
    private static String[] splitText(Regex pattern, String text, int limit) {
        int matchCount = 0;
        int index = 0;
        boolean matchLimited = limit > 0;
        ArrayList<String> matchList = new ArrayList<>();
        RegexMatcher m = matcher(pattern, text);
        while (m.find()) {
            if (!matchLimited || matchCount < limit - 1) {
                if (index == 0 && index == m.start() && m.start() == m.end()) {
                    continue;
                }
                matchList.add(text.substring(index, m.start()));
                index = m.end();
                ++matchCount;
            } else if (matchCount == limit - 1) {
                matchList.add(text.substring(index));
                index = m.end();
                ++matchCount;
            }
        }
        if (index == 0) {
            return new String[] {text};
        }
        if (!matchLimited || matchCount < limit) {
            matchList.add(text.substring(index));
        }
        int resultSize = matchList.size();
        if (limit == 0) {
            while (resultSize > 0 && matchList.get(resultSize - 1).isEmpty()) {
                resultSize--;
            }
        }
        String[] result = new String[resultSize];
        for (int i = 0; i < resultSize; i++) {
            result[i] = matchList.get(i);
        }
        return result;
    }

    public static boolean matches(String input, String regex) {
        return matcher(compile(regex), input).matches();
    }

    public static String replaceFirst(String input, String regex, String replacement) {
        return matcher(compile(regex), input).replaceFirst(replacement);
    }

    public static String replaceAll(String input, String regex, String replacement) {
        return matcher(compile(regex), input).replaceAll(replacement);
    }

    /** No body: what the matcher does not model is unsupported. */
    static native RegexNode unsupported();

    private boolean more() {
        return at < source.length();
    }

    private char peek() {
        return source.charAt(at);
    }

    private RegexNode alternation() {
        RegexNode first = sequence();
        if (!more() || peek() != '|') {
            return first;
        }
        RegexNode alternatives = RegexNode.of(RegexNode.ALT);
        alternatives.add(first);
        while (more() && peek() == '|') {
            at++;
            alternatives.add(sequence());
        }
        return alternatives;
    }

    private RegexNode sequence() {
        RegexNode sequence = RegexNode.of(RegexNode.SEQ);
        while (more() && peek() != '|' && peek() != ')') {
            sequence.add(quantified(atom()));
        }
        return sequence;
    }

    private RegexNode quantified(RegexNode atom) {
        if (!more()) {
            return atom;
        }
        int min;
        int max;
        boolean optional = false;
        char c = peek();
        if (c == '*') {
            min = 0;
            max = Integer.MAX_VALUE;
            at++;
        } else if (c == '+') {
            min = 1;
            max = Integer.MAX_VALUE;
            at++;
        } else if (c == '?') {
            min = 0;
            max = 1;
            optional = true;
            at++;
        } else if (c == '{') {
            at++;
            min = number();
            max = min;
            if (more() && peek() == ',') {
                at++;
                max = more() && peek() == '}' ? Integer.MAX_VALUE : number();
            }
            if (!more() || peek() != '}' || max < min) {
                unsupported();
            }
            at++;
        } else {
            return atom;
        }
        boolean greedy = true;
        if (more() && peek() == '?') {
            greedy = false;
            at++;
        } else if (more() && peek() == '+') {
            unsupported();
        }
        if (atom.kind == RegexNode.START || atom.kind == RegexNode.END) {
            unsupported();
        }
        // Groups that may capture an empty match inside a loop follow rules of Java's
        // implementation (`Loop`, `GroupCurly`) not modelled here.
        if (!optional && atom.minimum() == 0 && atom.captures()) {
            unsupported();
        }
        // Nor does Java's `GroupCurly` (a fixed-width group repeated) restore the groups inside
        // it when it backtracks.
        if (!optional && (atom.kind == RegexNode.GROUP || atom.grouped) && atom.width() >= 0) {
            RegexNode content = atom.kind == RegexNode.GROUP ? atom.atom : atom;
            if (content.captures()) {
                unsupported();
            }
        }
        RegexNode repeated = RegexNode.repeat(atom, min, max, greedy);
        repeated.optional = optional;
        return repeated;
    }

    private int number() {
        int start = at;
        int value = 0;
        while (more() && peek() >= '0' && peek() <= '9') {
            value = value * 10 + (peek() - '0');
            if (value > 100000) {
                unsupported();
            }
            at++;
        }
        if (at == start) {
            unsupported();
        }
        return value;
    }

    private RegexNode atom() {
        char c = peek();
        at++;
        switch (c) {
            case '.':
                return RegexNode.of(RegexNode.ANY);
            case '^':
                return RegexNode.of(RegexNode.START);
            case '$':
                return RegexNode.of(RegexNode.END);
            case '[':
                return characterClass();
            case '(':
                return group();
            case '\\':
                return escape(false);
            case '*':
            case '+':
            case '?':
            case '{':
                return unsupported();
            default:
                return RegexNode.character(c);
        }
    }

    private RegexNode group() {
        int number = -1;
        if (more() && peek() == '?') {
            at++;
            if (more() && peek() == ':') {
                at++;
            } else if (more() && peek() == '<' && at + 1 < source.length()
                    && isAsciiLetter(source.charAt(at + 1))) {
                at++;
                int start = at;
                while (more() && (isAsciiLetter(peek()) || (peek() >= '0' && peek() <= '9'))) {
                    at++;
                }
                if (at == start || !more() || peek() != '>' || !isAsciiLetter(source.charAt(start))) {
                    unsupported();
                }
                String name = source.substring(start, at);
                at++;
                if (names.contains(name)) {
                    unsupported();
                }
                number = ++count;
                names.add(name);
                numbers.add(number);
            } else {
                unsupported();
            }
        } else {
            number = ++count;
        }
        RegexNode inner = alternation();
        if (!more() || peek() != ')') {
            unsupported();
        }
        at++;
        if (number < 0) {
            inner.grouped = true;
            return inner;
        }
        return RegexNode.group(inner, number);
    }

    private static boolean isAsciiLetter(char c) {
        return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
    }

    /** After `\`: a class, a control character or a quoted character. */
    private RegexNode escape(boolean inClass) {
        if (!more()) {
            unsupported();
        }
        char c = peek();
        at++;
        switch (c) {
            case 'd':
                return RegexNode.digits(false);
            case 'D':
                return RegexNode.digits(true);
            case 'w':
                return RegexNode.word(false);
            case 'W':
                return RegexNode.word(true);
            case 's':
                return RegexNode.space(false);
            case 'S':
                return RegexNode.space(true);
            case 't':
                return RegexNode.character('\t');
            case 'n':
                return RegexNode.character('\n');
            case 'r':
                return RegexNode.character('\r');
            case 'f':
                return RegexNode.character('\f');
            case 'R':
                // Java refuses `\R` in a class.
                return inClass ? unsupported() : RegexNode.linebreak();
            default:
                if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9')) {
                    return unsupported();
                }
                return RegexNode.character(c);
        }
    }

    private RegexNode characterClass() {
        RegexNode set = RegexNode.of(RegexNode.CLASS);
        if (more() && peek() == '^') {
            set.negated = true;
            at++;
        }
        // A `]` that opens the class is one of its characters.
        for (boolean first = true;; first = false) {
            if (!more()) {
                unsupported();
            }
            char c = peek();
            if (c == ']' && !first) {
                at++;
                return set;
            }
            if (c == '[' || (c == '&' && at + 1 < source.length() && source.charAt(at + 1) == '&')) {
                unsupported();
            }
            at++;
            char low;
            if (c == '\\') {
                RegexNode escaped = escape(true);
                if (escaped.kind == RegexNode.CLASS) {
                    set.include(escaped);
                    continue;
                }
                low = escaped.c;
            } else {
                low = c;
            }
            if (more() && peek() == '-' && at + 1 < source.length() && source.charAt(at + 1) != ']') {
                at++;
                char high = peek();
                at++;
                if (high == '\\') {
                    RegexNode escaped = escape(true);
                    if (escaped.kind != RegexNode.CHAR) {
                        unsupported();
                    }
                    high = escaped.c;
                } else if (high == '[') {
                    unsupported();
                }
                if (high < low) {
                    unsupported();
                }
                set.range(low, high);
            } else {
                set.range(low, low);
            }
        }
    }

    /** The number of a named group; -1 for none. */
    int named(String name) {
        int index = names.indexOf(name);
        return index < 0 ? -1 : numbers.get(index);
    }
}
