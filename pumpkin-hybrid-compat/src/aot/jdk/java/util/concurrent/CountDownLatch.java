/*
 * The general frontend's `java.util.concurrent.CountDownLatch`: a count. One thread runs a module
 * at a time (see the `Thread` model), so `await()` on a count above zero would wait forever: it
 * throws instead.
 * Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.util.concurrent;

public class CountDownLatch {
    private long count;

    public CountDownLatch(int count) {
        if (count < 0) {
            throw new IllegalArgumentException("count < 0");
        }
        this.count = count;
    }

    public void countDown() {
        if (count > 0) {
            count--;
        }
    }

    public long getCount() {
        return count;
    }

    public void await() {
        if (count > 0) {
            throw new IllegalStateException("CountDownLatch.await would never return");
        }
    }
}
