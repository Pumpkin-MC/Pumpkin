package net.minecraft.util.datafix.fixes;

import com.mojang.datafixers.DSL;

/** The names of the data a mod's own fixers cover. */
public class References {
    public static final DSL.TypeReference BLOCK_ENTITY = reference("block_entity");
    public static final DSL.TypeReference ENTITY = reference("entity");
    public static final DSL.TypeReference ITEM_STACK = reference("item_stack");

    public static DSL.TypeReference reference(String name) {
        return new Name(name);
    }

    private static final class Name implements DSL.TypeReference {
        private final String name;

        Name(String name) {
            this.name = name;
        }

        @Override
        public String typeName() {
            return name;
        }

        @Override
        public String toString() {
            return "@" + name;
        }
    }
}
