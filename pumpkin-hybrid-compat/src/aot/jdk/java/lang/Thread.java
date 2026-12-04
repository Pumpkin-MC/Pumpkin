/*
 * The general frontend's `java.lang.Thread` for a mod's own threads. The host runs a module on
 * one thread at a time, so a thread runs where the module waits for it: `join()` runs a pending
 * thread to its end, and a method that starts a thread and then waits for it in the same method
 * (`CountDownLatch.await` or `join`, as Cobblemon's `ShowdownThread.launch`) runs it at the start
 * (`pumpkin$run`, which `mixins::awaited_threads` writes in place of `start`). Any other `start()`
 * leaves the thread pending.
 * shortcut: a thread nobody waits for never runs (Collective's translation downloads); give such
 * threads a host thread under the module lock when a mod needs their work.
 * Compiled into `library/` by
 *   javac --release 25 --patch-module java.base=src/aot/jdk -d <out> <file>
 */
package java.lang;

public class Thread implements Runnable {
    private final Runnable target;
    private String name;
    private boolean daemon;
    private boolean started;
    private boolean pending;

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
        pending = true;
    }

    /** `start()` where the same method then waits for the thread: it runs now, to its end. */
    public final void pumpkin$run() {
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

    /** Started and not yet run. */
    public final boolean isAlive() {
        return pending;
    }

    public final void join() {
        if (pending) {
            pending = false;
            run();
        }
    }

    public void interrupt() {}
}
