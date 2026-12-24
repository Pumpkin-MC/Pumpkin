/*
 * The general frontend's `java.util.concurrent.ConcurrentLinkedQueue`: `ConcurrentLinkedDeque`'s
 * model, whose first-in first-out half it is. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util.concurrent;

import java.util.Collection;

public class ConcurrentLinkedQueue<E> extends ConcurrentLinkedDeque<E> {
    public ConcurrentLinkedQueue() {}

    public ConcurrentLinkedQueue(Collection<? extends E> c) {
        super(c);
    }
}
