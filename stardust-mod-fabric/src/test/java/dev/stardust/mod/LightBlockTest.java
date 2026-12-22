package dev.stardust.mod;

import com.google.gson.JsonParser;
import com.mojang.serialization.JsonOps;
import net.minecraft.SharedConstants;
import net.minecraft.core.Holder;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.RegistryOps;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.crafting.Recipe;
import net.minecraft.world.item.crafting.ShapedRecipe;
import net.minecraft.world.item.crafting.display.ShapedCraftingRecipeDisplay;
import net.minecraft.world.item.crafting.display.SlotDisplay;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.LightBlock;
import org.junit.BeforeClass;
import org.junit.Test;

import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;

import static org.junit.Assert.*;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

public class LightBlockTest {
    @BeforeClass
    public static void bootstrapMinecraft() {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
    }

    @Test
    public void recipeLoadsAndProducesFourLights() throws Exception {
        var resource = getClass().getResourceAsStream("/data/stardust/recipe/light.json");
        assertNotNull(resource);
        try (var reader = new InputStreamReader(resource, StandardCharsets.UTF_8)) {
            var registries = RegistryAccess.fromRegistryOfRegistries(BuiltInRegistries.REGISTRY);
            var ops = RegistryOps.create(JsonOps.INSTANCE, registries);
            var recipe = (ShapedRecipe) Recipe.CODEC.parse(ops, JsonParser.parseReader(reader)).getOrThrow();
            var display = (ShapedCraftingRecipeDisplay) recipe.display().getFirst();
            var result = ((SlotDisplay.ItemStackSlotDisplay) display.result()).stack();
            assertTrue(result.is(Items.LIGHT));
            assertEquals(4, result.count());
        }
    }

    @Test
    public void emiIndexIncludesLightBlock() throws Exception {
        var resource = getClass().getResourceAsStream("/assets/emi/index/stacks/stardust_light.json");
        assertNotNull(resource);
        try (var reader = new InputStreamReader(resource, StandardCharsets.UTF_8)) {
            var index = JsonParser.parseReader(reader).getAsJsonObject();
            var entries = index.getAsJsonArray("added");
            assertEquals(1, entries.size());
            assertEquals("item:" + BuiltInRegistries.ITEM.getKey(Items.LIGHT),
                    entries.get(0).getAsJsonObject().get("stack").getAsString());
        }
    }

    @Test
    public void heldLightWrapsAroundInBothDirections() {
        var player = mock(Player.class);
        var light = LightBlock.setLightOnStack(new ItemStack(Holder.direct(Items.LIGHT)), 15);

        assertSame(InteractionResult.SUCCESS, StardustLightBlockInteraction.onRightClickItem(player, light));
        assertEquals(0, light.get(DataComponents.BLOCK_STATE).apply(Blocks.LIGHT.defaultBlockState()).getValue(LightBlock.LEVEL).intValue());

        when(player.isShiftKeyDown()).thenReturn(true);
        assertSame(InteractionResult.SUCCESS, StardustLightBlockInteraction.onRightClickItem(player, light));
        assertEquals(15, light.get(DataComponents.BLOCK_STATE).apply(Blocks.LIGHT.defaultBlockState()).getValue(LightBlock.LEVEL).intValue());
    }
}
