package pumpkin.codecs;

import net.minecraft.core.Holder;
import net.minecraft.world.level.levelgen.feature.Feature;
import net.minecraft.world.level.levelgen.feature.configurations.FeatureConfiguration;
import net.minecraft.world.level.levelgen.feature.configurations.SimpleBlockConfiguration;
import net.minecraft.world.level.levelgen.placement.PlacedFeature;
import net.minecraft.world.level.levelgen.placement.PlacementModifier;
import pumpkin.library.HostLevel;

public final class PlacementUtils {
    private PlacementUtils() {}

    /** The host's placed feature: of a configuration, which is the module's, it takes what it holds. */
    public static Holder<PlacedFeature> inlinePlaced(Feature<?> feature, FeatureConfiguration config, PlacementModifier... modifiers) {
        return HostLevel.placedFeature(feature, config instanceof SimpleBlockConfiguration block ? block.toPlace() : config, modifiers);
    }
}
