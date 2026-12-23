/*
 * Minecraft's packet of a mod's payload, without the codecs of its own payloads, which its
 * class makes: the server writes the payload with the codec the mod registered.
 */
package net.minecraft.network.protocol.common;

import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.PacketType;
import net.minecraft.network.protocol.common.custom.CustomPacketPayload;

public record ClientboundCustomPayloadPacket(CustomPacketPayload payload) implements Packet<ClientCommonPacketListener> {
    @Override
    public PacketType<ClientboundCustomPayloadPacket> type() {
        return null;
    }

    @Override
    public void handle(ClientCommonPacketListener listener) {}
}
