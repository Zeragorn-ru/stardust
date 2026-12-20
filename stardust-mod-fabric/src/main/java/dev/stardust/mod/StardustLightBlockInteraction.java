package dev.stardust.mod;

import net.minecraft.core.BlockPos;
import net.minecraft.core.component.DataComponents;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.BlockItemStateProperties;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.LightBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.BlockHitResult;

/** Взаимодействие с ванильным лайт-блоком в survival. */
public final class StardustLightBlockInteraction {
    private StardustLightBlockInteraction() {}

    /** Fabric UseBlockCallback: SUCCESS на клиенте отправляет клик на сервер. */
    public static InteractionResult onRightClickBlock(Player player, Level level, ItemStack stack, BlockHitResult hit) {
        if (player.isSpectator() || !stack.is(Items.LIGHT)) return InteractionResult.PASS;

        BlockPos clickedPos = hit.getBlockPos();
        BlockState clickedState = level.getBlockState(clickedPos);

        if (clickedState.is(Blocks.LIGHT)) {
            // Adventure-режим: прав на изменение чужого блока нет — иначе
            // игроки в adventure крутят уровень света.
            if (!player.mayBuild()) return InteractionResult.PASS;
            if (!level.isClientSide()) {
                int current = clickedState.getValue(LightBlock.LEVEL);
                int next = player.isShiftKeyDown() ? (current == 0 ? 15 : current - 1) : (current + 1) % 16;
                level.setBlock(clickedPos, clickedState.setValue(LightBlock.LEVEL, next), 3);
            }
            return level.isClientSide() ? InteractionResult.SUCCESS : InteractionResult.CONSUME;
        }

        BlockPos placementPos = clickedState.canBeReplaced()
                ? clickedPos
                : clickedPos.relative(hit.getDirection());
        BlockState placementState = level.getBlockState(placementPos);
        if (!placementState.canBeReplaced() || !player.mayBuild()) return InteractionResult.PASS;

        if (!level.isClientSide()) {
            level.setBlock(placementPos, getState(stack), 3);
            if (!player.getAbilities().instabuild) stack.shrink(1);
        }
        return level.isClientSide() ? InteractionResult.SUCCESS : InteractionResult.CONSUME;
    }

    /** Вызывается из ItemMixin при использовании предмета в воздухе. */
    public static InteractionResult onRightClickItem(Player player, ItemStack stack) {
        if (player.isSpectator() || !stack.is(Items.LIGHT)) return InteractionResult.PASS;

        int current = getState(stack).getValue(LightBlock.LEVEL);
        int next = player.isShiftKeyDown()
                ? (current == 0 ? 15 : current - 1)
                : (current + 1) % 16;
        // В 26.2 у ванильного предмета уровень 15 задан в прототипе компонента.
        LightBlock.setLightOnStack(stack, next);
        return InteractionResult.SUCCESS;
    }

    /** Вызывается из BlockMixin после разрушения игроком. */
    public static void onLightBlockDrops(Level level, BlockPos pos, BlockState state) {
        if (!state.is(Blocks.LIGHT)) return;

        ItemStack drop = new ItemStack(Items.LIGHT);
        LightBlock.setLightOnStack(drop, state.getValue(LightBlock.LEVEL));
        Block.popResource(level, pos, drop);
    }

    private static BlockState getState(ItemStack stack) {
        BlockState state = Blocks.LIGHT.defaultBlockState();
        BlockItemStateProperties properties = stack.get(DataComponents.BLOCK_STATE);
        return properties == null ? state : properties.apply(state);
    }

}
