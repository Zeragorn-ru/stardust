package dev.stardust.mod.mixin;

import net.fabricmc.fabric.api.client.rendering.v1.FabricRenderState;
import net.fabricmc.fabric.api.client.rendering.v1.RenderStateDataKey;
import net.minecraft.client.renderer.entity.CreeperRenderer;
import net.minecraft.client.renderer.entity.state.CreeperRenderState;
import net.minecraft.resources.Identifier;
import net.minecraft.world.entity.monster.Creeper;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.Unique;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(CreeperRenderer.class)
public abstract class CreeperRendererMixin {
    @Unique
    private static final Identifier STARDUST_NAGI_TEXTURE =
            Identifier.fromNamespaceAndPath("stardust", "textures/entity/creeper/nagi.png");
    @Unique
    private static final RenderStateDataKey<Boolean> STARDUST_USE_NAGI_TEXTURE = RenderStateDataKey.create();

    @Inject(method = "extractRenderState(Lnet/minecraft/world/entity/monster/Creeper;Lnet/minecraft/client/renderer/entity/state/CreeperRenderState;F)V",
            at = @At("TAIL"))
    private void stardust$extractCustomTexture(Creeper creeper, CreeperRenderState state, float partialTicks, CallbackInfo ci) {
        // Читаем имя сущности, а не подпись, которую ваниль может скрыть.
        var customName = creeper.getCustomName();
        String name = customName == null ? "" : customName.getString();
        boolean useNagiTexture = "nagi".equalsIgnoreCase(name)
                || "nagi289".equalsIgnoreCase(name)
                || "nagibator228".equalsIgnoreCase(name)
                || "sonazavar209".equalsIgnoreCase(name);
        ((FabricRenderState) state).setData(STARDUST_USE_NAGI_TEXTURE, useNagiTexture ? Boolean.TRUE : null);
    }

    @Inject(method = "getTextureLocation(Lnet/minecraft/client/renderer/entity/state/CreeperRenderState;)Lnet/minecraft/resources/Identifier;",
            at = @At("HEAD"), cancellable = true)
    private void stardust$useCustomTexture(CreeperRenderState state, CallbackInfoReturnable<Identifier> cir) {
        if (Boolean.TRUE.equals(((FabricRenderState) state).getData(STARDUST_USE_NAGI_TEXTURE))) {
            cir.setReturnValue(STARDUST_NAGI_TEXTURE);
        }
    }
}
