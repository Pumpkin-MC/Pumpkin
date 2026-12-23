package com.mojang.datafixers;

import com.mojang.datafixers.schemas.Schema;
import com.mojang.serialization.Dynamic;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import java.util.function.BiFunction;

/**
 * DataFixerUpper's builder without its rewriting: data of the version asked for is returned as it
 * is, as the real one does, and older data is refused, never passed on unfixed.
 * shortcut: a world saved by an older version of the mod does not load; compile the whole
 * library (its optics, and Guava's TypeToken) to upgrade one.
 */
public class DataFixerBuilder {
    private Schema last;

    public DataFixerBuilder(int dataVersion) {}

    public Schema addSchema(int version, BiFunction<Integer, Schema, Schema> factory) {
        last = factory.apply(version * 10, last);
        return last;
    }

    public void addFixer(DataFix fix) {}

    public Result build() {
        return new Result(last);
    }

    public static class Result implements DataFixer {
        private final Schema last;

        Result(Schema last) {
            this.last = last;
        }

        public DataFixer fixer() {
            return this;
        }

        public CompletableFuture<?> optimize(Set<DSL.TypeReference> types, Executor executor) {
            return CompletableFuture.completedFuture(null);
        }

        @Override
        public <T> Dynamic<T> update(DSL.TypeReference type, Dynamic<T> input, int version, int newVersion) {
            if (version < newVersion) {
                throw new IllegalStateException(type.typeName() + ": datos de la versión " + version + ", anterior a la " + newVersion);
            }
            return input;
        }

        @Override
        public Schema getSchema(int key) {
            return last;
        }
    }
}
