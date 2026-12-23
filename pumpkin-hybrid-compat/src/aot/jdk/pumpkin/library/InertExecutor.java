/*
 * A mod's or plugin's background executor (`ScheduledThreadPoolExecutor`,
 * `ScheduledExecutorService`, `ExecutorService`): what it is given to run now, as a save, runs
 * at once on the caller's thread. The timed tasks bStats' telemetry schedules never run, so
 * nothing is sent from the server. `Math.random` for the same code. Compiled into `library/` by
 *   javac --release 25 -d <out> -sourcepath src/aot/jdk src/aot/jdk/pumpkin/library/InertExecutor.java
 * shortcut: a plugin's own timed work would not get done; run it on the scheduler's tick when
 * one needs that. `submit`'s future is null.
 */
package pumpkin.library;

public final class InertExecutor implements java.util.concurrent.Executor {
    public InertExecutor() {}

    public InertExecutor(int threads) {}

    public InertExecutor(int threads, Object factory) {}

    public static InertExecutor newSingleThreadExecutor() {
        return new InertExecutor();
    }

    public static InertExecutor newSingleThreadExecutor(Object factory) {
        return new InertExecutor();
    }

    public static InertExecutor newFixedThreadPool(int threads) {
        return new InertExecutor(threads);
    }

    public static InertExecutor newFixedThreadPool(int threads, Object factory) {
        return new InertExecutor(threads, factory);
    }

    public static InertExecutor newScheduledThreadPool(int threads) {
        return new InertExecutor(threads);
    }

    public static InertExecutor newScheduledThreadPool(int threads, Object factory) {
        return new InertExecutor(threads, factory);
    }

    public static InertExecutor newCachedThreadPool() {
        return new InertExecutor();
    }

    public static InertExecutor newCachedThreadPool(Object factory) {
        return new InertExecutor();
    }

    public void setExecuteExistingDelayedTasksAfterShutdownPolicy(boolean value) {}

    public Object schedule(Runnable task, long delay, Object unit) {
        return null;
    }

    public Object scheduleAtFixedRate(Runnable task, long delay, long period, Object unit) {
        return null;
    }

    public Object scheduleWithFixedDelay(Runnable task, long delay, long period, Object unit) {
        return null;
    }

    public void execute(Runnable task) {
        task.run();
    }

    public Object submit(Runnable task) {
        task.run();
        return null;
    }

    public void shutdown() {}

    public boolean isShutdown() {
        return false;
    }

    public boolean awaitTermination(long timeout, Object unit) {
        return true;
    }

    /** `Math.random()`: a fresh generator's first double. */
    public static double random() {
        return new java.util.Random(HostClock.nanoTime()).nextDouble();
    }
}
