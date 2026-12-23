/*
 * Brigadier's reader of a command's text, for a mod's own argument types: the same reads and
 * the same errors, whose texts are vanilla's in English.
 */
package com.mojang.brigadier;

import com.mojang.brigadier.exceptions.CommandSyntaxException;
import com.mojang.brigadier.exceptions.SimpleCommandExceptionType;
import net.minecraft.network.chat.Component;

public class StringReader implements ImmutableStringReader {
    private final String string;
    private int cursor;

    public StringReader(StringReader other) {
        string = other.string;
        cursor = other.cursor;
    }

    public StringReader(String string) {
        this.string = string;
    }

    private CommandSyntaxException error(String text) {
        return new SimpleCommandExceptionType(Component.literal(text)).createWithContext(this);
    }

    public String getString() {
        return string;
    }

    public void setCursor(int cursor) {
        this.cursor = cursor;
    }

    public int getRemainingLength() {
        return string.length() - cursor;
    }

    public int getTotalLength() {
        return string.length();
    }

    public int getCursor() {
        return cursor;
    }

    public String getRead() {
        return string.substring(0, cursor);
    }

    public String getRemaining() {
        return string.substring(cursor);
    }

    public boolean canRead(int length) {
        return cursor + length <= string.length();
    }

    public boolean canRead() {
        return canRead(1);
    }

    public char peek() {
        return string.charAt(cursor);
    }

    public char peek(int offset) {
        return string.charAt(cursor + offset);
    }

    public char read() {
        return string.charAt(cursor++);
    }

    public void skip() {
        cursor++;
    }

    public static boolean isAllowedNumber(char c) {
        return c >= '0' && c <= '9' || c == '.' || c == '-';
    }

    public static boolean isQuotedStringStart(char c) {
        return c == '"' || c == '\'';
    }

    public static boolean isAllowedInUnquotedString(char c) {
        return c >= '0' && c <= '9' || c >= 'A' && c <= 'Z' || c >= 'a' && c <= 'z'
            || c == '_' || c == '-' || c == '.' || c == '+';
    }

    public void skipWhitespace() {
        while (canRead() && Character.isWhitespace(peek())) {
            skip();
        }
    }

    private String number(String kind) throws CommandSyntaxException {
        int start = cursor;
        while (canRead() && isAllowedNumber(peek())) {
            skip();
        }
        if (start == cursor) {
            throw error("Expected " + kind);
        }
        return string.substring(start, cursor);
    }

    public int readInt() throws CommandSyntaxException {
        int start = cursor;
        String number = number("integer");
        try {
            return Integer.parseInt(number);
        } catch (NumberFormatException e) {
            cursor = start;
            throw error("Invalid integer '" + number + "'");
        }
    }

    public long readLong() throws CommandSyntaxException {
        int start = cursor;
        String number = number("long");
        try {
            return Long.parseLong(number);
        } catch (NumberFormatException e) {
            cursor = start;
            throw error("Invalid long '" + number + "'");
        }
    }

    public double readDouble() throws CommandSyntaxException {
        int start = cursor;
        String number = number("double");
        try {
            return Double.parseDouble(number);
        } catch (NumberFormatException e) {
            cursor = start;
            throw error("Invalid double '" + number + "'");
        }
    }

    public float readFloat() throws CommandSyntaxException {
        int start = cursor;
        String number = number("float");
        try {
            return Float.parseFloat(number);
        } catch (NumberFormatException e) {
            cursor = start;
            throw error("Invalid float '" + number + "'");
        }
    }

    public String readUnquotedString() {
        int start = cursor;
        while (canRead() && isAllowedInUnquotedString(peek())) {
            skip();
        }
        return string.substring(start, cursor);
    }

    public String readQuotedString() throws CommandSyntaxException {
        if (!canRead()) {
            return "";
        }
        char next = peek();
        if (!isQuotedStringStart(next)) {
            throw error("Expected quote to start a string");
        }
        skip();
        return readStringUntil(next);
    }

    public String readStringUntil(char terminator) throws CommandSyntaxException {
        StringBuilder result = new StringBuilder();
        boolean escaped = false;
        while (canRead()) {
            char c = read();
            if (escaped) {
                if (c != terminator && c != '\\') {
                    setCursor(getCursor() - 1);
                    throw error("Invalid escape sequence '" + c + "' in quoted string");
                }
                result.append(c);
                escaped = false;
            } else if (c == '\\') {
                escaped = true;
            } else if (c == terminator) {
                return result.toString();
            } else {
                result.append(c);
            }
        }
        throw error("Unclosed quoted string");
    }

    public String readString() throws CommandSyntaxException {
        if (!canRead()) {
            return "";
        }
        char next = peek();
        if (isQuotedStringStart(next)) {
            skip();
            return readStringUntil(next);
        }
        return readUnquotedString();
    }

    public boolean readBoolean() throws CommandSyntaxException {
        int start = cursor;
        String value = readString();
        if (value.equals("true")) {
            return true;
        }
        if (value.equals("false")) {
            return false;
        }
        if (!value.isEmpty()) {
            cursor = start;
            throw error("Invalid bool, expected true or false but found '" + value + "'");
        }
        throw error("Expected bool");
    }

    public void expect(char c) throws CommandSyntaxException {
        if (!canRead() || peek() != c) {
            throw error("Expected '" + c + "'");
        }
        skip();
    }
}
