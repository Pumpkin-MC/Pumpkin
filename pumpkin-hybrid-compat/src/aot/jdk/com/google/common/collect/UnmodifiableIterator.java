/*
 * Guava's `UnmodifiableIterator`: an iterator whose `remove` is refused. Compiled into `library/`
 * with the other Guava models.
 */
package com.google.common.collect;

import java.util.Iterator;

public abstract class UnmodifiableIterator<E> implements Iterator<E> {
    protected UnmodifiableIterator() {}

    @Override
    public final void remove() {
        throw new UnsupportedOperationException();
    }
}
