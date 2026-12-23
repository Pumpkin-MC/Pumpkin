package pumpkin.codecs;

import java.util.function.Function;
import net.minecraft.core.Holder;
import net.minecraft.world.level.levelgen.structure.pools.StructureTemplatePool.Projection;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureProcessorList;

public final class LegacySinglePoolElement {
    private LegacySinglePoolElement() {}

    /** Inherited: {@code SinglePoolElement}'s own, which makes no legacy element. */
    public static Function<Projection, net.minecraft.world.level.levelgen.structure.pools.SinglePoolElement> single(
            String template, Holder<StructureProcessorList> processors) {
        return SinglePoolElement.single(template, processors);
    }
}
