/* A profiler that measures nothing: `Level.getProfiler` gives none. See `HostCodec`. */
package pumpkin.codecs;

import java.util.function.Supplier;

public final class ProfilerFiller {
    private ProfilerFiller() {}

    public static void push(net.minecraft.util.profiling.ProfilerFiller profiler, String name) {}

    public static void push(net.minecraft.util.profiling.ProfilerFiller profiler, Supplier<String> name) {}

    public static void pop(net.minecraft.util.profiling.ProfilerFiller profiler) {}

    public static void popPush(net.minecraft.util.profiling.ProfilerFiller profiler, String name) {}

    public static void popPush(net.minecraft.util.profiling.ProfilerFiller profiler, Supplier<String> name) {}

    public static void markForCharting(
        net.minecraft.util.profiling.ProfilerFiller profiler, net.minecraft.util.profiling.metrics.MetricCategory category) {}

    public static void incrementCounter(net.minecraft.util.profiling.ProfilerFiller profiler, String name) {}
}
