package fixture.mixin.mixins;

import com.llamalad7.mixinextras.injector.ModifyExpressionValue;
import com.llamalad7.mixinextras.injector.ModifyReturnValue;
import com.llamalad7.mixinextras.injector.wrapoperation.Operation;
import com.llamalad7.mixinextras.injector.wrapoperation.WrapOperation;
import com.llamalad7.mixinextras.injector.v2.WrapWithCondition;
import com.llamalad7.mixinextras.injector.wrapmethod.WrapMethod;
import org.spongepowered.asm.mixin.Dynamic;
import org.spongepowered.asm.mixin.injection.ModifyVariable;
import fixture.mixin.Shop;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.ModifyArg;
import org.spongepowered.asm.mixin.injection.Redirect;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(Shop.class)
public abstract class ShopMixin {
    @Redirect(method = "price", at = @At(value = "INVOKE", target = "Lfixture/mixin/Shop;base(I)I"))
    private static int hundred(int n) {
        return n * 100;
    }

    @ModifyArg(method = "total", at = @At(value = "INVOKE", target = "Ljava/lang/Math;max(II)I"), index = 1)
    private static int raise(int b) {
        return b + 1000;
    }

    @ModifyReturnValue(method = "tax", at = @At("RETURN"))
    private static int twice(int original) {
        return original * 2;
    }

    @ModifyExpressionValue(method = "discounted", at = @At(value = "INVOKE", target = "Lfixture/mixin/Shop;base(I)I"))
    private static int lower(int value) {
        return value - 1;
    }

    /** Runs the original with another argument, then adds to it. */
    @WrapOperation(method = "wrapped", at = @At(value = "INVOKE", target = "Lfixture/mixin/Shop;base(I)I"))
    private static int wrap(int n, Operation<Integer> original) {
        return original.call(n * 2) + 1000;
    }

    /** The whole method behind the handler, which runs it with another argument. */
    @WrapMethod(method = "quoted")
    private static int wrapQuoted(int n, Operation<Integer> original) {
        return original.call(n * 10) * 2;
    }

    /** Only even amounts are recorded. */
    @WrapWithCondition(method = "recorded", at = @At(value = "INVOKE", target = "Lfixture/mixin/Shop;record(I)V"))
    private static boolean evenOnly(int n) {
        return n % 2 == 0;
    }

    /** The second parameter is clamped before the body runs; `@Dynamic` is only a marker. */
    @Dynamic
    @ModifyVariable(method = "adjusted", at = @At("HEAD"), ordinal = 1)
    private static int clampSecond(int m) {
        return Math.min(m, 9);
    }

    @Inject(method = "audited", at = @At(value = "INVOKE", target = "Lfixture/mixin/Shop;record(I)V"), cancellable = true)
    private static void refuseLarge(int n, CallbackInfoReturnable<Integer> cir) {
        if (n > 5) {
            cir.setReturnValue(-5);
        }
    }

    /** With lambdas of other shapes than the target's. */
    @Inject(method = "picked", at = @At("HEAD"), cancellable = true)
    private static void pickNegative(int n, CallbackInfoReturnable<Integer> cir) {
        java.util.function.IntPredicate negative = x -> x < 0;
        java.util.function.IntUnaryOperator less = x -> x - 1;
        if (negative.test(n)) {
            cir.setReturnValue(less.applyAsInt(n));
        }
    }
}
