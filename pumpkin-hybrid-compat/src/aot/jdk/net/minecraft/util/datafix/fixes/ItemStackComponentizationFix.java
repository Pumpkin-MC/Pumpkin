package net.minecraft.util.datafix.fixes;

import com.mojang.datafixers.DataFix;
import com.mojang.datafixers.TypeRewriteRule;
import com.mojang.datafixers.schemas.Schema;

/** Minecraft's fix as {@link com.mojang.datafixers.DataFixerBuilder}'s model takes it: made, never run. */
public class ItemStackComponentizationFix extends DataFix {
    public ItemStackComponentizationFix(Schema outputSchema) {
        super(outputSchema, true);
    }

    @Override
    protected TypeRewriteRule makeRule() {
        throw new UnsupportedOperationException();
    }
}
