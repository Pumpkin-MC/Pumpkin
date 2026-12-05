/*
 * Guava's `Function`, a `java.util.function.Function` of its own name. Compiled into `library/`
 * (as `GuavaFunction.class`) with the other Guava models.
 */
package com.google.common.base;

@FunctionalInterface
public interface Function<F, T> extends java.util.function.Function<F, T> {
    @Override
    T apply(F input);
}
