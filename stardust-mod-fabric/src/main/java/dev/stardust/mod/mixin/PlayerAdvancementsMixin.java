package dev.stardust.mod.mixin;

import dev.stardust.mod.StardustBacapDependencies;
import net.minecraft.advancements.AdvancementHolder;
import net.minecraft.advancements.triggers.CriteriaTriggers;
import net.minecraft.advancements.triggers.Criterion;
import net.minecraft.advancements.triggers.CriterionTrigger;
import net.minecraft.server.PlayerAdvancements;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import net.minecraft.server.level.ServerPlayer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Shadow;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;
import dev.stardust.mod.StardustSuperChallengeHealth;

/**
 * Трекер выдачи advancement: в Fabric API нет события AdvancementEvent
 * (NeoForge), поэтому вешаем хук на PlayerAdvancements.award — в момент,
 * когда прогресс достигает 100% и advancement реально выдан.
 */
@Mixin(PlayerAdvancements.class)
public abstract class PlayerAdvancementsMixin implements StardustBacapDependencies.Owner {
    @Unique
    private final StardustBacapDependencies stardust$dependencies = new StardustBacapDependencies();

    @Override
    public StardustBacapDependencies stardust$bacapDependencies() {
        return stardust$dependencies;
    }

    @Inject(method = "addListener", at = @At("HEAD"), cancellable = true)
    private void stardust$addLocationListener(Criterion<?> criterion, PlayerAdvancements.TriggerInstanceKey listener,
            CallbackInfo ci) {
        if (stardust$dependencies.register(criterion, listener)) ci.cancel();
    }

    @Inject(method = "removeListener", at = @At("HEAD"))
    private void stardust$removeLocationListener(CriterionTrigger<?> trigger, PlayerAdvancements.TriggerInstanceKey listener,
            CallbackInfo ci) {
        if (trigger == CriteriaTriggers.LOCATION) stardust$dependencies.remove(listener);
    }

    @Inject(method = "clearTriggers", at = @At("HEAD"))
    private void stardust$clearLocationListeners(CallbackInfo ci) {
        stardust$dependencies.clear();
    }

    @Inject(method = {"award", "revoke"}, at = @At("RETURN"))
    private void stardust$queueDependentCriteria(AdvancementHolder advancement, String criterion,
            CallbackInfoReturnable<Boolean> cir) {
        if (cir.getReturnValueZ()) stardust$dependencies.progressChanged(advancement.id());
    }

    @Shadow
    private ServerPlayer player;

    @Inject(method = "award", at = @At(value = "INVOKE",
            target = "Lnet/minecraft/advancements/AdvancementRewards;grant(Lnet/minecraft/server/level/ServerPlayer;)V"))
    private void stardust$onAdvancementGranted(AdvancementHolder advancement, String criterion,
            CallbackInfoReturnable<Boolean> cir) {
        // Vanilla выдаёт награду только при переходе от незавершённого прогресса к завершённому.
        StardustSuperChallengeHealth.onAdvancementEarned(player, advancement.id());
    }
}
