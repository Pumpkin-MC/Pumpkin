package plugin;

import srv.Block;

/** A plugin block whose arrays are cast, as Kotlin does before a `Block...` parameter. */
public final class Crate extends Block {
    public Crate() {
        super(1);
    }

    public static int copied(int length) {
        Object[] crates = java.util.Arrays.copyOf((Object[]) new Crate[length], length);
        Block[] blocks = (Crate[]) crates;
        return blocks.length;
    }
}
