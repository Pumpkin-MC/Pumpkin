/* `DebugPackets`, which does nothing in the game players run. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Mob;
import net.minecraft.world.entity.ai.goal.GoalSelector;
import net.minecraft.world.level.pathfinder.Path;

public final class DebugPackets {
    private DebugPackets() {}

    public static void sendEntityBrain(LivingEntity entity) {}

    public static void sendGoalSelector(net.minecraft.world.level.Level level, Mob mob, GoalSelector goals) {}

    public static void sendPathFindingPacket(net.minecraft.world.level.Level level, Mob mob, Path path, float distance) {}

    public static void sendPoiTicketCountPacket(ServerLevel level, BlockPos at) {}
}
