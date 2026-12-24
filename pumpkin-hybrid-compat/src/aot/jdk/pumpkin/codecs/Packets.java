/* Minecraft's own packets about an entity, as the bytes a client of the module's version reads. */
package pumpkin.codecs;

import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import net.minecraft.core.RegistryAccess;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.codec.StreamCodec;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.world.entity.Entity;
import pumpkin.library.HostLevel;

public final class Packets {
    private Packets() {}

    /** The path of the packet's type; */
    public static String name(Object packet) {
        return ((Packet<?>) packet).type().id().getPath();
    }

    @SuppressWarnings({"unchecked", "rawtypes"})
    private static StreamCodec<? super RegistryFriendlyByteBuf, Object> codec(Object packet) {
        StreamCodec codec;
        if (packet instanceof ClientboundMoveEntityPacket.PosRot) {
            codec = ClientboundMoveEntityPacket.PosRot.STREAM_CODEC;
        } else if (packet instanceof ClientboundMoveEntityPacket.Pos) {
            codec = ClientboundMoveEntityPacket.Pos.STREAM_CODEC;
        } else if (packet instanceof ClientboundMoveEntityPacket.Rot) {
            codec = ClientboundMoveEntityPacket.Rot.STREAM_CODEC;
        } else if (packet instanceof ClientboundRotateHeadPacket) {
            codec = ClientboundRotateHeadPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundSetEntityMotionPacket) {
            codec = ClientboundSetEntityMotionPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundTeleportEntityPacket) {
            codec = ClientboundTeleportEntityPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundSetEntityDataPacket) {
            codec = ClientboundSetEntityDataPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundUpdateAttributesPacket) {
            codec = ClientboundUpdateAttributesPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundAddEntityPacket) {
            codec = ClientboundAddEntityPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundSetEquipmentPacket) {
            codec = ClientboundSetEquipmentPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundSetPassengersPacket) {
            codec = ClientboundSetPassengersPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundSetEntityLinkPacket) {
            codec = ClientboundSetEntityLinkPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundAnimatePacket) {
            codec = ClientboundAnimatePacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundEntityEventPacket) {
            codec = ClientboundEntityEventPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundDamageEventPacket) {
            codec = ClientboundDamageEventPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundHurtAnimationPacket) {
            codec = ClientboundHurtAnimationPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundProjectilePowerPacket) {
            codec = ClientboundProjectilePowerPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundRemoveEntitiesPacket) {
            codec = ClientboundRemoveEntitiesPacket.STREAM_CODEC;
        } else if (packet instanceof ClientboundPlaceGhostRecipePacket) {
            codec = ClientboundPlaceGhostRecipePacket.STREAM_CODEC;
        } else {
            codec = null;
        }
        return codec;
    }

    /** The packet's body, or null when its class is none of these. */
    public static byte[] bytes(Object packet, RegistryAccess registries) {
        StreamCodec<? super RegistryFriendlyByteBuf, Object> codec = codec(packet);
        if (codec == null) {
            return null;
        }
        ByteBuf bytes = Unpooled.buffer();
        codec.encode(new RegistryFriendlyByteBuf(bytes, registries), packet);
        byte[] out = new byte[bytes.readableBytes()];
        bytes.readBytes(out);
        return out;
    }

    static void broadcast(Entity entity, boolean self, Packet<?> packet) {
        HostLevel.broadcast(entity.getId(), self, name(packet), bytes(packet, entity.registryAccess()));
    }}
