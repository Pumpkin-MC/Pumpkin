/*
 * Gson's `FieldNamingPolicy`: the JSON name of a field without `@SerializedName`.
 * shortcut: letters are told apart in ASCII, as Java field names in mods are; Gson uses
 * Unicode's `Character.isUpperCase`.
 */
package com.google.gson;

public enum FieldNamingPolicy {
    IDENTITY,
    UPPER_CAMEL_CASE,
    UPPER_CAMEL_CASE_WITH_SPACES,
    UPPER_CASE_WITH_UNDERSCORES,
    LOWER_CASE_WITH_UNDERSCORES,
    LOWER_CASE_WITH_DASHES,
    LOWER_CASE_WITH_DOTS;

    /** As Gson's `translateName`. */
    String translate(String name) {
        switch (this) {
            case IDENTITY:
                return name;
            case UPPER_CAMEL_CASE:
                return upperFirst(name);
            case UPPER_CAMEL_CASE_WITH_SPACES:
                return upperFirst(separate(name, ' '));
            case UPPER_CASE_WITH_UNDERSCORES:
                return separate(name, '_').toUpperCase();
            case LOWER_CASE_WITH_UNDERSCORES:
                return separate(name, '_').toLowerCase();
            case LOWER_CASE_WITH_DASHES:
                return separate(name, '-').toLowerCase();
            default:
                return separate(name, '.').toLowerCase();
        }
    }

    private static String separate(String name, char separator) {
        StringBuilder out = new StringBuilder();
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (c >= 'A' && c <= 'Z' && out.length() != 0) {
                out.append(separator);
            }
            out.append(c);
        }
        return out.toString();
    }

    private static String upperFirst(String name) {
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (c >= 'A' && c <= 'Z') {
                return name;
            }
            if (c >= 'a' && c <= 'z') {
                return name.substring(0, i) + (char) (c - 'a' + 'A') + name.substring(i + 1);
            }
        }
        return name;
    }
}
