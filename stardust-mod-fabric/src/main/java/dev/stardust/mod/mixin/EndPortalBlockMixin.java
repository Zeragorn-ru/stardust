package dev.stardust.mod.mixin;

import dev.stardust.mod.StardustEndPortalToggle;
import net.minecraft.core.BlockPos;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.InsideBlockEffectApplier;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.EndPortalBlock;
import net.minecraft.world.level.block.state.BlockState;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * Тумблер портала в Энд (/stardust end off): стоящий в портале игрок
 * не получает setAsInsidePortal, пока тумблер выключен. В 26.2 у
 * EndPortalBlock нет use/useWithoutItem — телепортация начинается
 * именно в entityInside, поэтому точка одна и покрывает и «клик»,
 * и просто вход в блок.
 *
 * <p>Выход из Энда не трогаем (dimension == END → ваниль): игрок,
 * каким-то образом оказавшийся в Энде, всегда может вернуться.
 * Spectator-игроков ваниль не телепортирует и без нас.</p>
 */
@Mixin(EndPortalBlock.class)
public abstract class EndPortalBlockMixin {

    @Inject(method = "entityInside", at = @At("HEAD"), cancellable = true)
    private void stardust$gateEndPortal(
            BlockState state,
            Level level,
            BlockPos pos,
            Entity entity,
            InsideBlockEffectApplier effectApplier,
            boolean isPrecise,
            CallbackInfo ci) {
        if (level.isClientSide() || level.dimension() == Level.END) return;
        if (!entity.canUsePortal(false)) return;
        if (!(entity instanceof ServerPlayer player)) return;
        if (StardustEndPortalToggle.isEnabled()) return;
        ci.cancel();
        StardustEndPortalToggle.notifyBlocked(player);
    }
}
