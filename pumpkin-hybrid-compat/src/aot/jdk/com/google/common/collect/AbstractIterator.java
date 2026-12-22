/* Guava's `AbstractIterator`, which `BlockPos.betweenClosed` and its kin extend. Compiled into `library/`. */
package com.google.common.collect;

import java.util.NoSuchElementException;

public abstract class AbstractIterator<T> extends UnmodifiableIterator<T> {
    private static final int NOT_READY = 0;
    private static final int READY = 1;
    private static final int DONE = 2;

    private int state;
    private T next;

    protected AbstractIterator() {}

    protected abstract T computeNext();

    protected final T endOfData() {
        state = DONE;
        return null;
    }

    @Override
    public final boolean hasNext() {
        if (state == NOT_READY) {
            next = computeNext();
            if (state != DONE) {
                state = READY;
            }
        }
        return state == READY;
    }

    @Override
    public final T next() {
        if (!hasNext()) {
            throw new NoSuchElementException();
        }
        state = NOT_READY;
        T result = next;
        next = null;
        return result;
    }

    public final T peek() {
        if (!hasNext()) {
            throw new NoSuchElementException();
        }
        return next;
    }
}
