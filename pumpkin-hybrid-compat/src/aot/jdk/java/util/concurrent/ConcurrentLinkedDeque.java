/*
 * The general frontend's `java.util.concurrent.ConcurrentLinkedDeque`: single-threaded module
 * model extending `ArrayDeque`. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util.concurrent;

import java.util.ArrayDeque;
import java.util.Collection;

public class ConcurrentLinkedDeque<E> extends ArrayDeque<E> {
    public ConcurrentLinkedDeque() {}

    public ConcurrentLinkedDeque(Collection<? extends E> c) {
        super(c);
    }

    @Override
    public boolean addAll(Collection<? extends E> c) {
        if (c == this) {
            throw new IllegalArgumentException();
        }
        boolean modified = false;
        for (E e : c) {
            if (add(e)) {
                modified = true;
            }
        }
        return modified;
    }
}
