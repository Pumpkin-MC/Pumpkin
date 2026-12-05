/* `java.util.regex.Matcher` over a `Regex`: see there. */
package pumpkin.library;

public final class RegexMatcher {
    private static final int SEQ = 0;
    private static final int GROUP_END = 1;
    private static final int REPEAT = 2;
    private static final int ACCEPT = 3;

    private final Regex pattern;
    private String text;
    /** The region: matching starts at `from` and sees the text up to `limit`. */
    private int from;
    private int limit;
    /** The groups of the last match, `start, end` per group with group 0 first; -1 unset. */
    private int[] groups;
    private boolean matched;
    /** The last match's start (-1 for none) and end, as Java's `first` and `last`. */
    private int first = -1;
    private int last;
    /** For `matches`: the match must end at the text's end. */
    private boolean whole;
    /** Where `appendReplacement` copies the text from next. */
    private int appendPosition;

    RegexMatcher(Regex pattern, String text) {
        this.pattern = pattern;
        this.text = text;
        this.limit = text.length();
        this.groups = new int[(pattern.groups + 1) * 2];
    }

    /** A continuation: what follows once a node matched, as a chain. */
    private static final class Frame {
        final int kind;
        final RegexNode node;
        final int index;
        final int at;
        final Frame next;

        Frame(int kind, RegexNode node, int index, int at, Frame next) {
            this.kind = kind;
            this.node = node;
            this.index = index;
            this.at = at;
            this.next = next;
        }
    }

    private boolean node(RegexNode node, int i, Frame k) {
        switch (node.kind) {
            case RegexNode.CHAR:
            case RegexNode.CLASS:
            case RegexNode.ANY:
                return i < limit && node.accepts(text.charAt(i)) && then(k, i + 1);
            case RegexNode.START:
                return i == from && then(k, i);
            case RegexNode.END:
                return atEnd(i) && then(k, i);
            case RegexNode.SEQ:
                return then(new Frame(SEQ, node, 0, i, k), i);
            case RegexNode.ALT:
                for (RegexNode alternative : node.items) {
                    if (node(alternative, i, k)) {
                        return true;
                    }
                }
                return false;
            case RegexNode.GROUP:
                return node(node.atom, i, new Frame(GROUP_END, node, 0, i, k));
            default:
                return repeat(node, 0, i, k);
        }
    }

    /** `$` without `MULTILINE`: the end, or before a line terminator that ends the text. */
    private boolean atEnd(int i) {
        int n = limit;
        if (i == n) {
            return true;
        }
        if (i == n - 1) {
            char c = text.charAt(i);
            return c == '\n' || c == '\r' || c == '\u0085' || c == ' ' || c == ' ';
        }
        return i == n - 2 && text.charAt(i) == '\r' && text.charAt(i + 1) == '\n';
    }

    private boolean repeat(RegexNode node, int count, int i, Frame k) {
        if (node.optional) {
            return node.greedy
                    ? node(node.atom, i, k) || then(k, i)
                    : then(k, i) || node(node.atom, i, k);
        }
        // A group of fixed width 0 past its minimum, as Java's `GroupCurly`: its content runs
        // once, keeping what groups inside capture, but the group itself captures nothing.
        if (count >= node.min
                && (node.atom.kind == RegexNode.GROUP || node.atom.grouped)
                && node.atom.width() == 0) {
            RegexNode content = node.atom.kind == RegexNode.GROUP ? node.atom.atom : node.atom;
            return node(content, i, k) || then(k, i);
        }
        Frame again = new Frame(REPEAT, node, count + 1, i, k);
        if (count < node.min) {
            return node(node.atom, i, again);
        }
        if (node.greedy) {
            return (count < node.max && node(node.atom, i, again)) || then(k, i);
        }
        return then(k, i) || (count < node.max && node(node.atom, i, again));
    }

    private boolean then(Frame k, int i) {
        if (k == null) {
            return true;
        }
        switch (k.kind) {
            case SEQ:
                if (k.index == k.node.items.length) {
                    return then(k.next, i);
                }
                return node(k.node.items[k.index], i, new Frame(SEQ, k.node, k.index + 1, i, k.next));
            case GROUP_END: {
                int slot = k.node.group * 2;
                int oldStart = groups[slot];
                int oldEnd = groups[slot + 1];
                groups[slot] = k.at;
                groups[slot + 1] = i;
                if (then(k.next, i)) {
                    return true;
                }
                groups[slot] = oldStart;
                groups[slot + 1] = oldEnd;
                return false;
            }
            case REPEAT:
                // An iteration that matched nothing ends the loop, as Java's `Loop`: what follows
                // runs, even below the minimum.
                if (i == k.at) {
                    return then(k.next, i);
                }
                return repeat(k.node, k.index, i, k.next);
            default:
                if (whole && i != limit) {
                    return false;
                }
                groups[0] = k.at;
                groups[1] = i;
                return true;
        }
    }

    private boolean search(int start, boolean anchored) {
        first = -1;
        for (int at = start; at <= limit; at++) {
            for (int g = 0; g < groups.length; g++) {
                groups[g] = -1;
            }
            if (node(pattern.root, at, new Frame(ACCEPT, null, 0, at, null))) {
                matched = true;
                first = groups[0];
                last = groups[1];
                return true;
            }
            if (anchored) {
                break;
            }
        }
        matched = false;
        return false;
    }

    public boolean matches() {
        whole = true;
        boolean found = search(from, true);
        whole = false;
        return found;
    }

    /** A match starting at the region's start, not needing to reach its end. */
    public boolean lookingAt() {
        return search(from, true);
    }

    public boolean find() {
        int start = Math.max(last, from);
        if (start == first) {
            start++;
        }
        if (start > limit) {
            matched = false;
            first = -1;
            return false;
        }
        return search(start, false);
    }

    /**
     * `region(start, end)`: what matching sees.
     * shortcut: bounds are opaque and anchoring, Java's defaults, whatever
     * `useTransparentBounds` and `useAnchoringBounds` ask; honour them when a pattern looks
     * outside its region.
     */
    public RegexMatcher region(int start, int end) {
        if (start < 0 || start > end || end > text.length()) {
            throw new IndexOutOfBoundsException("start " + start + ", end " + end);
        }
        reset();
        from = start;
        limit = end;
        return this;
    }

    public RegexMatcher useTransparentBounds(boolean transparent) {
        return this;
    }

    public RegexMatcher useAnchoringBounds(boolean anchoring) {
        return this;
    }

    /** `reset(input)`: the same pattern over another text. */
    public RegexMatcher reset(CharSequence input) {
        text = input.toString();
        return reset();
    }

    /** `toMatchResult()`: the last match, kept apart from later searches. */
    public RegexMatcher toMatchResult() {
        RegexMatcher snapshot = new RegexMatcher(pattern, text);
        snapshot.groups = groups.clone();
        snapshot.matched = matched;
        snapshot.first = first;
        snapshot.last = last;
        snapshot.from = from;
        snapshot.limit = limit;
        return snapshot;
    }

    public Regex pattern() {
        return pattern;
    }

    /** Whether the last search reached the region's end. */
    // shortcut: true only when the last match ended there or none was found; track every read
    // when a mod asks after a partial match.
    public boolean hitEnd() {
        return !matched || last == limit;
    }

    /** `find(start)`: resets, then the next match from `start`, as Java's. */
    public boolean find(int start) {
        if (start < 0 || start > text.length()) {
            throw new IndexOutOfBoundsException("Illegal start index");
        }
        reset();
        return search(start, false);
    }

    public RegexMatcher reset() {
        first = -1;
        last = 0;
        from = 0;
        limit = text.length();
        matched = false;
        appendPosition = 0;
        return this;
    }

    /** The text since the last append up to the match, then the replacement expanded. */
    public RegexMatcher appendReplacement(StringBuilder out, String replacement) {
        requireMatch();
        StringBuilder expanded = new StringBuilder();
        expand(replacement, expanded);
        out.append(text.substring(appendPosition, groups[0]));
        out.append(expanded.toString());
        appendPosition = groups[1];
        return this;
    }

    /** The text after the last append. */
    public StringBuilder appendTail(StringBuilder out) {
        out.append(text.substring(appendPosition));
        return out;
    }

    private void requireMatch() {
        if (!matched) {
            throw new IllegalStateException("No match found");
        }
    }

    public int start() {
        if (!matched) {
            throw new IllegalStateException("No match available");
        }
        return groups[0];
    }

    public int end() {
        if (!matched) {
            throw new IllegalStateException("No match available");
        }
        return groups[1];
    }

    public int start(int group) {
        requireMatch();
        if (group < 0 || group > pattern.groups) {
            throw new IndexOutOfBoundsException("No group " + group);
        }
        return groups[group * 2];
    }

    public int end(int group) {
        requireMatch();
        if (group < 0 || group > pattern.groups) {
            throw new IndexOutOfBoundsException("No group " + group);
        }
        return groups[group * 2 + 1];
    }

    public int start(String name) {
        return start(namedGroup(name));
    }

    public int end(String name) {
        return end(namedGroup(name));
    }

    private int namedGroup(String name) {
        int number = pattern.named(name);
        if (number < 0) {
            throw new IllegalArgumentException("No group with name <" + name + ">");
        }
        return number;
    }

    public int groupCount() {
        return pattern.groups;
    }

    public String group() {
        return group(0);
    }

    public String group(int group) {
        requireMatch();
        if (group < 0 || group > pattern.groups) {
            throw new IndexOutOfBoundsException("No group " + group);
        }
        int start = groups[group * 2];
        return start < 0 ? null : text.substring(start, groups[group * 2 + 1]);
    }

    public String group(String name) {
        requireMatch();
        int number = pattern.named(name);
        if (number < 0) {
            throw new IllegalArgumentException("No group with name <" + name + ">");
        }
        return group(number);
    }

    public static String quoteReplacement(String s) {
        if (s.indexOf('\\') == -1 && s.indexOf('$') == -1) {
            return s;
        }
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\' || c == '$') {
                out.append('\\');
            }
            out.append(c);
        }
        return out.toString();
    }

    /** `appendReplacement`'s expansion of `$n`, `${name}` and `\x`. */
    private void expand(String replacement, StringBuilder out) {
        int i = 0;
        while (i < replacement.length()) {
            char c = replacement.charAt(i);
            if (c == '\\') {
                i++;
                if (i == replacement.length()) {
                    throw new IllegalArgumentException("character to be escaped is missing");
                }
                out.append(replacement.charAt(i));
                i++;
            } else if (c == '$') {
                i++;
                if (i == replacement.length()) {
                    throw new IllegalArgumentException("Illegal group reference: group index is missing");
                }
                int number;
                if (replacement.charAt(i) == '{') {
                    i++;
                    int start = i;
                    while (i < replacement.length() && isNameChar(replacement.charAt(i), i == start)) {
                        i++;
                    }
                    if (i == start) {
                        if (i < replacement.length() && replacement.charAt(i) == '}') {
                            throw new IllegalArgumentException("named capturing group has 0 length name");
                        }
                        Regex.unsupported();
                    }
                    if (i == replacement.length() || replacement.charAt(i) != '}') {
                        throw new IllegalArgumentException("named capturing group is missing trailing '}'");
                    }
                    String name = replacement.substring(start, i);
                    i++;
                    number = pattern.named(name);
                    if (number < 0) {
                        throw new IllegalArgumentException("No group with name {" + name + "}");
                    }
                } else {
                    int digit = replacement.charAt(i) - '0';
                    if (digit < 0 || digit > 9) {
                        throw new IllegalArgumentException("Illegal group reference");
                    }
                    number = digit;
                    i++;
                    while (i < replacement.length()) {
                        int next = replacement.charAt(i) - '0';
                        if (next < 0 || next > 9) {
                            break;
                        }
                        int bigger = number * 10 + next;
                        if (bigger > pattern.groups) {
                            break;
                        }
                        number = bigger;
                        i++;
                    }
                    if (number > pattern.groups) {
                        throw new IndexOutOfBoundsException("No group " + number);
                    }
                }
                String value = group(number);
                if (value != null) {
                    out.append(value);
                }
            } else {
                out.append(c);
                i++;
            }
        }
    }

    private static boolean isNameChar(char c, boolean leading) {
        boolean letter = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z');
        return letter || (!leading && c >= '0' && c <= '9');
    }

    public String replaceFirst(String replacement) {
        if (replacement == null) {
            throw new NullPointerException("replacement");
        }
        reset();
        if (!find()) {
            return text;
        }
        StringBuilder out = new StringBuilder();
        out.append(text.substring(0, groups[0]));
        expand(replacement, out);
        out.append(text.substring(groups[1]));
        return out.toString();
    }

    public String replaceAll(String replacement) {
        reset();
        if (!find()) {
            return text;
        }
        StringBuilder out = new StringBuilder();
        int copied = 0;
        do {
            out.append(text.substring(copied, groups[0]));
            expand(replacement, out);
            copied = groups[1];
        } while (find());
        out.append(text.substring(copied));
        return out.toString();
    }
}
