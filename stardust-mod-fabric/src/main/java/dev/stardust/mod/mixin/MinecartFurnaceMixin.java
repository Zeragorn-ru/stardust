package dev.stardust.mod.mixin;

import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.vehicle.minecart.AbstractMinecart;
import net.minecraft.world.entity.vehicle.minecart.MinecartFurnace;
import net.minecraft.world.level.Level;
import org.spongepowered.asm.mixin.Mixin;

@Mixin(MinecartFurnace.class)
public abstract class MinecartFurnaceMixin extends AbstractMinecart {
    protected MinecartFurnaceMixin(EntityType<?> type, Level level) {
        super(type, level);
    }

    // Лава не поджигает вагонетку с печью: иначе она получит урон и после выезда.
    @Override
    public void lavaIgnite() {
    }

    @Override
    public void lavaHurt() {
    }
}
