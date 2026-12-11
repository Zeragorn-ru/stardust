package dev.stardust.mod;

import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.exceptions.CommandSyntaxException;
import net.minecraft.SharedConstants;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.core.Holder;
import net.minecraft.core.component.DataComponentMap;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.chat.Component;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.component.ItemLore;
import org.junit.Before;
import org.junit.BeforeClass;
import org.junit.Test;

import static org.junit.Assert.*;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

public class ItemCustomizationTest {
    private final CommandDispatcher<CommandSourceStack> dispatcher = new CommandDispatcher<>();
    private final CommandSourceStack source = mock(CommandSourceStack.class);
    private final ServerPlayer player = mock(ServerPlayer.class);
    private ItemStack item;
    private ItemStack offhand;

    @BeforeClass
    public static void bootstrapMinecraft() {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
    }

    @Before
    public void setup() throws CommandSyntaxException {
        // В 26.2 прототипы предметов загружаются из данных мира. Для теста задаём прототип отдельно.
        item = new ItemStack(Holder.direct(Items.DIAMOND_SWORD, DataComponentMap.builder()
                .set(DataComponents.ITEM_NAME, Component.literal("Алмазный меч"))
                .set(DataComponents.RARITY, net.minecraft.world.item.Rarity.COMMON)
                .build()));
        offhand = new ItemStack(Holder.direct(Items.STICK), 4);
        StardustServerLifecycle.registerCommands(dispatcher);
        when(source.getEntity()).thenReturn(player);
        when(source.getPlayerOrException()).thenReturn(player);
        when(player.getMainHandItem()).thenReturn(item);
        when(player.getOffhandItem()).thenReturn(offhand);
    }

    @Test
    public void renameWithFormattingAndReset() throws CommandSyntaxException {
        run("rename ##12Ab34&lМеч&r / obfuscatedXnoobfuscatedY");
        var name = item.get(DataComponents.CUSTOM_NAME);
        assertEquals("Меч / XY", name.getString());
        assertFalse(name.getStyle().isItalic());
        var segments = name.getSiblings();
        assertEquals(0x12ab34, segments.get(0).getStyle().getColor().getValue());
        assertTrue(segments.get(0).getStyle().isBold());
        assertEquals(0xffffff, segments.get(1).getStyle().getColor().getValue());
        assertTrue(segments.get(2).getStyle().isObfuscated());
        assertFalse(segments.get(3).getStyle().isObfuscated());
        run("resetname");
        assertNull(item.get(DataComponents.CUSTOM_NAME));
    }

    @Test
    public void resetClearsInheritedTooltipFormatting() throws CommandSyntaxException {
        run("addloreline &c&l&o&n&m&kСтили&RСброс");
        run("setloreline 2 &aЦвет resetСброс");
        var tooltip = item.get(DataComponents.LORE).styledLines();
        for (var line : tooltip) {
            line.visit((style, text) -> {
                if (text.equals("Сброс")) {
                    assertEquals(0xffffff, style.getColor().getValue());
                    assertFalse(style.isItalic());
                    assertFalse(style.isBold());
                    assertFalse(style.isUnderlined());
                    assertFalse(style.isStrikethrough());
                    assertFalse(style.isObfuscated());
                    return java.util.Optional.of(text);
                }
                return java.util.Optional.empty();
            }, net.minecraft.network.chat.Style.EMPTY).orElseThrow();
        }
    }

    @Test
    public void editLoreAndRejectOversizedChanges() throws CommandSyntaxException {
        run("setloreline 3 Третья");
        run("replaceloreline 2 Вторая");
        run("insertloreline 2 Вставка");
        run("addloreline Последняя");
        run("removeloreline 1");
        var lines = item.get(DataComponents.LORE).lines();
        assertEquals(java.util.List.of("Вставка", "Вторая", "Третья", "Последняя"),
                lines.stream().map(line -> line.getString()).toList());
        assertThrows(CommandSyntaxException.class, () -> run("removeloreline 5"));
        assertThrows(CommandSyntaxException.class, () -> run("setloreline 2147483647 Далеко"));
        run("replaceloreline " + ItemLore.MAX_LINES + " Граница");
        var fullLore = item.get(DataComponents.LORE);
        assertEquals(ItemLore.MAX_LINES, fullLore.lines().size());
        assertThrows(CommandSyntaxException.class, () -> run("addloreline Лишняя"));
        assertThrows(CommandSyntaxException.class, () -> run("insertloreline 1 Лишняя"));
        assertSame(fullLore, item.get(DataComponents.LORE));
    }

    @Test
    public void rarityAndCloneUseVanillaAppearanceComponents() throws CommandSyntaxException {
        var originalRarity = item.get(DataComponents.RARITY);
        run("rarity legendary");
        assertEquals(0xffaa00, item.getHoverName().getStyle().getColor().getValue());
        assertEquals(originalRarity, item.get(DataComponents.RARITY));
        run("addloreline &bСтрока");
        run("glow");
        assertEquals(Boolean.TRUE, item.get(DataComponents.ENCHANTMENT_GLINT_OVERRIDE));
        run("removeglow");
        run("cloneitemmeta");
        assertEquals(item.get(DataComponents.CUSTOM_NAME), offhand.get(DataComponents.CUSTOM_NAME));
        assertEquals(item.get(DataComponents.LORE).lines(), offhand.get(DataComponents.LORE).lines());
        assertEquals(Boolean.FALSE, offhand.get(DataComponents.ENCHANTMENT_GLINT_OVERRIDE));
        assertSame(Items.STICK, offhand.getItem());
        assertEquals(4, offhand.getCount());

        run("resetrarity");
        run("removeloreline 1");
        item.remove(DataComponents.ENCHANTMENT_GLINT_OVERRIDE);
        run("cloneitemmeta");
        assertNull(offhand.get(DataComponents.CUSTOM_NAME));
        assertNull(offhand.get(DataComponents.LORE));
        assertNull(offhand.get(DataComponents.ENCHANTMENT_GLINT_OVERRIDE));
    }

    private void run(String command) throws CommandSyntaxException {
        assertEquals(1, dispatcher.execute(command, source));
    }
}
