package pumpkin.codecs;

import java.util.function.Function;
import net.minecraft.core.Holder;
import net.minecraft.world.level.levelgen.structure.pools.StructureTemplatePool.Projection;
import net.minecraft.world.level.levelgen.structure.templatesystem.StructureProcessorList;
import pumpkin.library.HostLevel;

public final class SinglePoolElement {
    private SinglePoolElement() {}

    public static Function<Projection, net.minecraft.world.level.levelgen.structure.pools.SinglePoolElement> single(
            String template, Holder<StructureProcessorList> processors) {
        return projection -> HostLevel.building(template, processors, projection);
    }
}
