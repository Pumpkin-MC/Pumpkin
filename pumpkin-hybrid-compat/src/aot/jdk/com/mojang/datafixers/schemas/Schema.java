package com.mojang.datafixers.schemas;

/** A schema as {@link com.mojang.datafixers.DataFixerBuilder}'s model takes it: without its types. */
public class Schema {
    private final int versionKey;
    protected final Schema parent;

    public Schema(int versionKey, Schema parent) {
        this.versionKey = versionKey;
        this.parent = parent;
    }

    public int getVersionKey() {
        return versionKey;
    }

    public Schema getParent() {
        return parent;
    }
}
