package dev.stardust.mod;

import com.mojang.brigadier.Command;
import com.mojang.brigadier.CommandDispatcher;
import com.mojang.brigadier.arguments.IntegerArgumentType;
import com.mojang.brigadier.arguments.StringArgumentType;
import com.mojang.brigadier.builder.LiteralArgumentBuilder;
import com.mojang.brigadier.context.CommandContext;
import com.mojang.brigadier.exceptions.CommandSyntaxException;
import com.mojang.brigadier.exceptions.SimpleCommandExceptionType;
import net.minecraft.ChatFormatting;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.Commands;
import net.minecraft.core.component.DataComponents;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.Style;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.component.ItemLore;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.regex.Pattern;

final class StardustItemCustomization {
    private static final Pattern TEXT_FORMAT = Pattern.compile(
            "#{1,2}[0-9a-f]{6}|&[0-9a-fklmnor]|"
                    + "no(?:bold|n?italic|underline|strike|magic|obfuscated|obf)|"
                    + "bold|italic|underline|strike|magic|obfuscated|obf|reset",
            Pattern.CASE_INSENSITIVE);
    // Пустой стиль наследует цвет и курсив подсказки предмета.
    private static final Style RESET_STYLE = Style.EMPTY.withColor(ChatFormatting.WHITE)
            .withBold(false).withItalic(false).withUnderlined(false)
            .withStrikethrough(false).withObfuscated(false);
    private static final SimpleCommandExceptionType EMPTY_HAND = new SimpleCommandExceptionType(
            Component.literal("Возьмите предмет в основную руку."));
    private static final SimpleCommandExceptionType INVALID_LINE = new SimpleCommandExceptionType(
            Component.literal("Строки с таким номером нет."));
    private static final SimpleCommandExceptionType LORE_TOO_LONG = new SimpleCommandExceptionType(
            Component.literal("Описание может содержать до " + ItemLore.MAX_LINES + " строк."));
    private static final SimpleCommandExceptionType INVALID_RARITY = new SimpleCommandExceptionType(
            Component.literal("Доступные значения: common, uncommon, rare, epic, legendary."));

    private StardustItemCustomization() {}

    static void register(CommandDispatcher<CommandSourceStack> dispatcher) {
        dispatcher.register(playerCommand("rename")
                .then(Commands.argument("args", StringArgumentType.greedyString()).executes(context -> {
                    var item = heldItem(context);
                    var name = styledText(StringArgumentType.getString(context, "args")).withStyle(style -> style.withItalic(false));
                    item.set(DataComponents.CUSTOM_NAME, name);
                    return success(context, Component.literal("Новое имя: ").append(name));
                })));
        dispatcher.register(playerCommand("resetname").executes(StardustItemCustomization::resetName));
        dispatcher.register(playerCommand("rarity")
                .then(Commands.argument("type", StringArgumentType.word())
                        .suggests((context, builder) -> {
                            for (var rarity : List.of("common", "uncommon", "rare", "epic", "legendary")) {
                                if (rarity.startsWith(builder.getRemainingLowerCase())) builder.suggest(rarity);
                            }
                            return builder.buildFuture();
                        })
                        .executes(StardustItemCustomization::setRarity)));
        dispatcher.register(playerCommand("resetrarity").executes(StardustItemCustomization::resetName));
        dispatcher.register(playerCommand("glow").executes(context -> setGlow(context, true)));
        dispatcher.register(playerCommand("removeglow").executes(context -> setGlow(context, false)));
        dispatcher.register(playerCommand("cloneitemmeta").executes(StardustItemCustomization::copyAppearance));

        Command<CommandSourceStack> setLine = context -> editLore(context,
                IntegerArgumentType.getInteger(context, "line") - 1, false);
        dispatcher.register(indexedLoreCommand("setloreline", "line", setLine));
        dispatcher.register(indexedLoreCommand("replaceloreline", "line", setLine));
        dispatcher.register(indexedLoreCommand("insertloreline", "before", context -> editLore(context,
                IntegerArgumentType.getInteger(context, "before") - 1, true)));
        dispatcher.register(playerCommand("addloreline")
                .then(Commands.argument("text", StringArgumentType.greedyString()).executes(context -> {
                    var item = heldItem(context);
                    var lore = item.getOrDefault(DataComponents.LORE, ItemLore.EMPTY);
                    if (lore.lines().size() >= ItemLore.MAX_LINES) throw LORE_TOO_LONG.create();
                    var line = styledText(StringArgumentType.getString(context, "text"));
                    item.set(DataComponents.LORE, lore.withLineAdded(line));
                    return success(context, Component.literal("Добавлена строка: ").append(line));
                })));
        dispatcher.register(playerCommand("removeloreline")
                .then(Commands.argument("line", IntegerArgumentType.integer(1)).executes(context -> {
                    var item = heldItem(context);
                    var lines = loreLines(item);
                    int index = IntegerArgumentType.getInteger(context, "line") - 1;
                    if (index >= lines.size()) throw INVALID_LINE.create();
                    lines.remove(index);
                    item.set(DataComponents.LORE, new ItemLore(List.copyOf(lines)));
                    return success(context, Component.literal("Удалена строка описания №" + (index + 1) + "."));
                })));
    }

    private static LiteralArgumentBuilder<CommandSourceStack> playerCommand(String name) {
        return Commands.literal(name).requires(source -> source.getEntity() instanceof ServerPlayer);
    }

    private static LiteralArgumentBuilder<CommandSourceStack> indexedLoreCommand(
            String name, String indexArgument, Command<CommandSourceStack> command) {
        return playerCommand(name).then(Commands.argument(indexArgument, IntegerArgumentType.integer(1, ItemLore.MAX_LINES))
                .then(Commands.argument("text", StringArgumentType.greedyString()).executes(command)));
    }

    private static ItemStack heldItem(CommandContext<CommandSourceStack> context) throws CommandSyntaxException {
        var item = context.getSource().getPlayerOrException().getMainHandItem();
        if (item.isEmpty()) throw EMPTY_HAND.create();
        return item;
    }

    private static int success(CommandContext<CommandSourceStack> context, Component message) {
        context.getSource().sendSuccess(() -> message, true);
        return 1;
    }

    private static int resetName(CommandContext<CommandSourceStack> context) throws CommandSyntaxException {
        heldItem(context).remove(DataComponents.CUSTOM_NAME);
        return success(context, Component.literal("Восстановлено стандартное имя предмета."));
    }

    private static int setRarity(CommandContext<CommandSourceStack> context) throws CommandSyntaxException {
        var item = heldItem(context);
        var rarity = StringArgumentType.getString(context, "type").toLowerCase(Locale.ROOT);
        var color = switch (rarity) {
            case "common" -> ChatFormatting.WHITE;
            case "uncommon" -> ChatFormatting.GREEN;
            case "rare" -> ChatFormatting.BLUE;
            case "epic" -> ChatFormatting.DARK_PURPLE;
            case "legendary" -> ChatFormatting.GOLD;
            default -> throw INVALID_RARITY.create();
        };
        // Редкость здесь задаёт цвет имени. Игровой компонент RARITY не меняется.
        item.set(DataComponents.CUSTOM_NAME, item.getHoverName().copy()
                .setStyle(Style.EMPTY.withColor(color).withItalic(false)));
        return success(context, Component.literal("Установлен цвет редкости " + rarity + "."));
    }

    private static int setGlow(CommandContext<CommandSourceStack> context, boolean enabled) throws CommandSyntaxException {
        heldItem(context).set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, enabled);
        return success(context, Component.literal(enabled ? "Блеск включён." : "Блеск выключен."));
    }

    private static int copyAppearance(CommandContext<CommandSourceStack> context) throws CommandSyntaxException {
        var source = heldItem(context);
        var target = context.getSource().getPlayerOrException().getOffhandItem();
        if (target.isEmpty()) {
            throw new SimpleCommandExceptionType(Component.literal("Возьмите предмет назначения во вторую руку.")).create();
        }
        var name = source.get(DataComponents.CUSTOM_NAME);
        var lore = source.getOrDefault(DataComponents.LORE, ItemLore.EMPTY);
        target.set(DataComponents.CUSTOM_NAME, name == null ? null : name.copy());
        target.set(DataComponents.LORE, lore.lines().isEmpty() ? null : new ItemLore(List.copyOf(lore.lines())));
        target.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, source.get(DataComponents.ENCHANTMENT_GLINT_OVERRIDE));
        return success(context, Component.literal("Имя, описание и настройка блеска скопированы во вторую руку."));
    }

    private static List<Component> loreLines(ItemStack item) {
        return new ArrayList<>(item.getOrDefault(DataComponents.LORE, ItemLore.EMPTY).lines());
    }

    private static int editLore(CommandContext<CommandSourceStack> context, int index, boolean insert) throws CommandSyntaxException {
        var item = heldItem(context);
        var lines = loreLines(item);
        if (insert && lines.size() >= ItemLore.MAX_LINES) throw LORE_TOO_LONG.create();
        var text = styledText(StringArgumentType.getString(context, "text"));
        while (lines.size() < index) lines.add(Component.empty());
        if (insert || index == lines.size()) {
            lines.add(index, text);
        } else {
            lines.set(index, text);
        }
        item.set(DataComponents.LORE, new ItemLore(List.copyOf(lines)));
        return success(context, Component.literal("Строка описания №" + (index + 1) + ": ").append(text));
    }

    private static MutableComponent styledText(String text) {
        var result = Component.empty();
        var style = Style.EMPTY;
        var matcher = TEXT_FORMAT.matcher(text);
        int offset = 0;
        while (matcher.find()) {
            if (offset < matcher.start()) {
                result.append(Component.literal(text.substring(offset, matcher.start())).setStyle(style));
            }
            style = applyFormat(style, matcher.group().toLowerCase(Locale.ROOT));
            offset = matcher.end();
        }
        if (offset < text.length()) result.append(Component.literal(text.substring(offset)).setStyle(style));
        return result;
    }

    private static Style applyFormat(Style style, String format) {
        if (format.startsWith("#")) {
            return style.withColor(Integer.parseInt(format.substring(format.length() - 6), 16));
        }
        return switch (format) {
            case "&l", "bold" -> style.withBold(true);
            case "nobold" -> style.withBold(false);
            case "&o", "italic" -> style.withItalic(true);
            case "noitalic", "nonitalic" -> style.withItalic(false);
            case "&n", "underline" -> style.withUnderlined(true);
            case "nounderline" -> style.withUnderlined(false);
            case "&m", "strike" -> style.withStrikethrough(true);
            case "nostrike" -> style.withStrikethrough(false);
            case "&k", "magic", "obf", "obfuscated" -> style.withObfuscated(true);
            case "nomagic", "noobf", "noobfuscated" -> style.withObfuscated(false);
            case "&r", "reset" -> RESET_STYLE;
            default -> style.withColor(ChatFormatting.getByCode(format.charAt(1)));
        };
    }
}
