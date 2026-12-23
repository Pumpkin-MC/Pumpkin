/*
 * `EnchantmentHelper` for the mods' creatures. See `HostCodec`.
 * shortcut: a creature's own equipment and its attacker's weapon count as unenchanted, which is
 * vanilla's answer for them; ask the host for the effects when enchanted gear must matter.
 */
package pumpkin.codecs;

import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponentType;
import net.minecraft.resources.ResourceKey;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.util.RandomSource;
import net.minecraft.world.DifficultyInstance;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.enchantment.providers.EnchantmentProvider;

public final class EnchantmentHelper {
    private EnchantmentHelper() {}

    public static void doPostAttackEffects(ServerLevel level, Entity hurt, DamageSource source) {}

    public static void enchantItemFromProvider(ItemStack stack, RegistryAccess registries, ResourceKey<EnchantmentProvider> provider, DifficultyInstance difficulty, RandomSource random) {}

    public static float getDamageProtection(ServerLevel level, LivingEntity hurt, DamageSource source) {
        return 0;
    }

    public static boolean has(ItemStack stack, DataComponentType<?> effect) {
        return false;
    }

    public static boolean isImmuneToDamage(ServerLevel level, LivingEntity hurt, DamageSource source) {
        return false;
    }

    public static float modifyArmorEffectiveness(ServerLevel level, ItemStack stack, Entity hurt, DamageSource source, float value) {
        return value;
    }

    public static float modifyDamage(ServerLevel level, ItemStack stack, Entity hurt, DamageSource source, float value) {
        return value;
    }

    public static float modifyKnockback(ServerLevel level, ItemStack stack, Entity hurt, DamageSource source, float value) {
        return value;
    }

    public static float processEquipmentDropChance(ServerLevel level, LivingEntity dead, DamageSource source, float value) {
        return value;
    }

    public static int processMobExperience(ServerLevel level, Entity killer, Entity dead, int value) {
        return value;
    }

    public static void runLocationChangedEffects(ServerLevel level, LivingEntity entity) {}

    public static void runLocationChangedEffects(ServerLevel level, ItemStack stack, LivingEntity entity, EquipmentSlot slot) {}

    public static void stopLocationBasedEffects(ItemStack stack, LivingEntity entity, EquipmentSlot slot) {}

    public static void tickEffects(ServerLevel level, LivingEntity entity) {}
}
