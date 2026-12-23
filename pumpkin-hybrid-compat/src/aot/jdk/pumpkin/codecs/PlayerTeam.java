/* `PlayerTeam.formatNameForTeam`. See `HostCodec`. */
package pumpkin.codecs;

import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.world.scores.Team;

public final class PlayerTeam {
    private PlayerTeam() {}

    public static MutableComponent formatNameForTeam(Team team, Component name) {
        return team == null ? name.copy() : team.getFormattedName(name);
    }
}
