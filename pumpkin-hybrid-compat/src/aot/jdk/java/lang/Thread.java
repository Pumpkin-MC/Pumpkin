/*
 * The general frontend's `java.lang.Thread` for a mod's own threads. The host runs a module on
 * one thread at a time, so `start()` runs `run()` to its end before it returns: what a mod that
 * starts a thread and waits for it (Cobblemon's `ShowdownThread.launch`: `start()`, then
 * `latch.await()`) sees on the JVM.
 * shortcut: a thread whose `run()` never returns (a loop serving a queue) would stop the call
 * that starts it; give such a thread a host thread under the module lock when a mod needs one.
 * Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.lang;

public class Thread implements Runnable {
    private final Runnable target;
    private String name;
    private boolean daemon;
    private boolean started;

    public Thread() {
        this(null, "Thread");
    }

    public Thread(String name) {
        this(null, name);
    }

    public Thread(Runnable target) {
        this(target, "Thread");
    }

    public Thread(Runnable target, String name) {
        this.target = target;
        this.name = name;
    }

    @Override
    public void run() {
        if (target != null) {
            target.run();
        }
    }

    public void start() {
        if (started) {
            throw new IllegalStateException("Thread already started");
        }
        started = true;
        run();
    }

    public final String getName() {
        return name;
    }

    public final void setName(String name) {
        this.name = name;
    }

    public final boolean isDaemon() {
        return daemon;
    }

    public final void setDaemon(boolean on) {
        daemon = on;
    }

    /** It ran to its end inside `start()`. */
    public final boolean isAlive() {
        return false;
    }

    public final void join() {}

    public void interrupt() {}
}
