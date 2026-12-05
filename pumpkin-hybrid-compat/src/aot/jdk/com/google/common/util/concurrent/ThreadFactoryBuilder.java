/*
 * Guava's `ThreadFactoryBuilder`: its settings, and a factory that makes the module's threads.
 * Compiled into `library/` with the other Guava models.
 */
package com.google.common.util.concurrent;

import java.util.concurrent.ThreadFactory;

public final class ThreadFactoryBuilder {
    // shortcut: the name format, daemon flag and priority are kept, not applied; the module's
    // threads have none of them. Apply them when a mod reads a thread's name or priority.
    private String nameFormat;
    private Boolean daemon;
    private Integer priority;

    public ThreadFactoryBuilder() {}

    public ThreadFactoryBuilder setNameFormat(String nameFormat) {
        this.nameFormat = nameFormat;
        return this;
    }

    public ThreadFactoryBuilder setDaemon(boolean daemon) {
        this.daemon = daemon;
        return this;
    }

    public ThreadFactoryBuilder setPriority(int priority) {
        if (priority < Thread.MIN_PRIORITY || priority > Thread.MAX_PRIORITY) {
            throw new IllegalArgumentException("Thread priority (" + priority + ") must be in the range");
        }
        this.priority = priority;
        return this;
    }

    public ThreadFactory build() {
        return Thread::new;
    }
}
