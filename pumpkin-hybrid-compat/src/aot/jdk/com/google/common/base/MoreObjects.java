/* Guava's `MoreObjects`. Compiled into `library/`. */
package com.google.common.base;

public final class MoreObjects {
    private MoreObjects() {}

    public static <T> T firstNonNull(T first, T second) {
        if (first != null) {
            return first;
        }
        if (second != null) {
            return second;
        }
        throw new NullPointerException("Both parameters are null");
    }

    public static ToStringHelper toStringHelper(Object self) {
        return new ToStringHelper(self.getClass().getSimpleName());
    }

    public static ToStringHelper toStringHelper(String name) {
        return new ToStringHelper(name);
    }

    public static final class ToStringHelper {
        private final StringBuilder text;
        private String separator = "";

        ToStringHelper(String name) {
            text = new StringBuilder(name).append('{');
        }

        public ToStringHelper add(String name, Object value) {
            text.append(separator).append(name).append('=').append(String.valueOf(value));
            separator = ", ";
            return this;
        }

        public ToStringHelper add(String name, int value) {
            return add(name, String.valueOf(value));
        }

        @Override
        public String toString() {
            return text.toString() + "}";
        }
    }
}
