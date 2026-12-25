/* What a mod's item does to a sign's text. See `HostCodec`. */
package pumpkin.codecs;

import java.util.function.UnaryOperator;
import net.minecraft.world.level.block.entity.SignText;

public final class SignBlockEntity {
    private SignBlockEntity() {}

    public static boolean updateText(
        net.minecraft.world.level.block.entity.SignBlockEntity sign, UnaryOperator<SignText> change, boolean front) {
        SignText text = sign.getText(front);
        SignText changed = change.apply(text);
        return changed != text && sign.setText(changed, front);
    }
}
