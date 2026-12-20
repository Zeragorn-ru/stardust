package dev.stardust.mod.mixin;

import dev.stardust.mod.StardustLightBlockInteraction;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.Item;
import net.minecraft.world.level.Level;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfoReturnable;

@Mixin(Item.class)
public abstract class ItemMixin {
    @Inject(method = "use", at = @At("HEAD"), cancellable = true)
    private void stardust$cycleLightLevel(Level level, Player player, InteractionHand hand,
            CallbackInfoReturnable<InteractionResult> cir) {
        // В отличие от UseItemCallback, этот вызов идёт после отправки выбранного слота.
        InteractionResult result = StardustLightBlockInteraction.onRightClickItem(player, player.getItemInHand(hand));
        if (result != InteractionResult.PASS) {
            cir.setReturnValue(result);
        }
    }
}
