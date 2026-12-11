package dev.stardust.mod.mixin;

import dev.stardust.mod.StardustBacapDependencies;
import net.minecraft.advancements.triggers.PlayerTrigger;
import net.minecraft.server.level.ServerPlayer;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Redirect;

@Mixin(ServerPlayer.class)
public abstract class ServerPlayerAdvancementMixin {
    @Redirect(method = "doTick", at = @At(value = "INVOKE",
            target = "Lnet/minecraft/advancements/triggers/PlayerTrigger;trigger(Lnet/minecraft/server/level/ServerPlayer;)V"))
    private void stardust$checkLocation(PlayerTrigger trigger, ServerPlayer player) {
        var advancements = player.getAdvancements();
        var dependencies = ((StardustBacapDependencies.Owner) advancements).stardust$bacapDependencies();
        // Снимок до выдачи любых критериев LOCATION. Цепочки ждут следующего прохода, как в ванили.
        var matches = dependencies.collect(advancements, player.level().getServer().getAdvancements());
        trigger.trigger(player);
        dependencies.award(advancements, matches);
    }
}
