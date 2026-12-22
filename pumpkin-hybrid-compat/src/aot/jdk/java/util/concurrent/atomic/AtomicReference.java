/*
 * The general frontend's `java.util.concurrent.atomic.AtomicReference`: single-threaded module
 * model matching `AtomicInteger`. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util.concurrent.atomic;

public class AtomicReference<V> {
    private V value;

    public AtomicReference() {}

    public AtomicReference(V initialValue) {
        value = initialValue;
    }

    public final V get() {
        return value;
    }

    public final void set(V next) {
        value = next;
    }

    public final V getPlain() {
        return value;
    }

    public final void setPlain(V next) {
        value = next;
    }

    public final V updateAndGet(java.util.function.UnaryOperator<V> update) {
        value = update.apply(value);
        return value;
    }

    public final V getAndUpdate(java.util.function.UnaryOperator<V> update) {
        V old = value;
        value = update.apply(old);
        return old;
    }

    public final void lazySet(V next) {
        value = next;
    }

    public final V getAndSet(V next) {
        V old = value;
        value = next;
        return old;
    }

    public final boolean compareAndSet(V expected, V next) {
        if (value != expected) {
            return false;
        }
        value = next;
        return true;
    }

    public final boolean weakCompareAndSet(V expected, V next) {
        return compareAndSet(expected, next);
    }

    @Override
    public String toString() {
        return String.valueOf(value);
    }
}
