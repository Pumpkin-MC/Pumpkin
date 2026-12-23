/* `ServerChunkCache`'s packets to who tracks an entity. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.network.protocol.Packet;
import net.minecraft.world.entity.Entity;

public final class ServerChunkCache {
    private ServerChunkCache() {}

    public static void broadcast(net.minecraft.server.level.ServerChunkCache chunks, Entity entity, Packet<?> packet) {
        Packets.broadcast(entity, false, packet);
    }

    public static void broadcastAndSend(net.minecraft.server.level.ServerChunkCache chunks, Entity entity, Packet<?> packet) {
        Packets.broadcast(entity, true, packet);
    }
}
