package dev.stardust.mod.mixin;

import dev.stardust.mod.StardustMaintenance;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.contents.TranslatableContents;
import net.minecraft.server.players.NameAndId;
import net.minecraft.server.players.PlayerList;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

import java.net.SocketAddress;

@Mixin(PlayerList.class)
public abstract class PlayerListMixin {

    @Inject(method = "canPlayerLogin", at = @At("RETURN"), cancellable = true)
    private void stardust$checkMaintenance(SocketAddress address, NameAndId profile,
                                           CallbackInfoReturnable<Component> cir) {
        if (cir.getReturnValue() != null) return;
        Component denial = StardustMaintenance.loginDenial(((PlayerList) (Object) this).getServer(), profile.id());
        if (denial != null) cir.setReturnValue(denial);
    }

    @Inject(
        method = "broadcastSystemMessage(Lnet/minecraft/network/chat/Component;Z)V",
        at = @At("HEAD"),
        cancellable = true
    )
    private void stardust$suppressVanillaJoinLeave(Component message, boolean bypassHiddenChat, CallbackInfo ci) {
        if (message != null && message.getContents() instanceof TranslatableContents tc) {
            String key = tc.getKey();
            if ("multiplayer.player.joined".equals(key)
                    || "multiplayer.player.joined.renamed".equals(key)
                    || "multiplayer.player.left".equals(key)) {
                ci.cancel();
            }
        }
    }
}
