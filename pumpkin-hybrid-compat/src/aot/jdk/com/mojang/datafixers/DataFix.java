package com.mojang.datafixers;

import com.mojang.datafixers.schemas.Schema;

/** A fix as {@link DataFixerBuilder}'s model takes it: made, never run. */
public abstract class DataFix {
    private final Schema outputSchema;

    public DataFix(Schema outputSchema, boolean changesType) {
        this.outputSchema = outputSchema;
    }

    protected abstract TypeRewriteRule makeRule();

    protected Schema getOutputSchema() {
        return outputSchema;
    }
}
