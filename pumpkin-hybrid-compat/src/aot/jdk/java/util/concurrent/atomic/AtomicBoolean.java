/*
 * The general frontend's `java.util.concurrent.atomic.AtomicBoolean`: single-threaded module
 * model matching `AtomicInteger`. Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util.concurrent.atomic;

public class AtomicBoolean {
    private boolean value;

    public AtomicBoolean() {}

    public AtomicBoolean(boolean initialValue) {
        value = initialValue;
    }

    public final boolean get() {
        return value;
    }

    public final void set(boolean next) {
        value = next;
    }

    public final void lazySet(boolean next) {
        value = next;
    }

    public final boolean getAndSet(boolean next) {
        boolean old = value;
        value = next;
        return old;
    }

    public final boolean compareAndSet(boolean expected, boolean next) {
        if (value != expected) {
            return false;
        }
        value = next;
        return true;
    }

    public final boolean weakCompareAndSet(boolean expected, boolean next) {
        return compareAndSet(expected, next);
    }

    @Override
    public String toString() {
        return Boolean.toString(value);
    }
}
