package dev.stardust.mod;

import com.mojang.brigadier.CommandDispatcher;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.commands.CommandSourceStack;
import net.minecraft.commands.arguments.EntityArgument;
import net.minecraft.commands.arguments.MessageArgument;
import net.minecraft.commands.Commands;
import net.minecraft.ChatFormatting;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.HoverEvent;
import net.minecraft.network.chat.MutableComponent;
import net.minecraft.network.chat.PlayerChatMessage;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.sounds.SoundEvents;
import net.minecraft.sounds.SoundSource;

import java.util.ArrayList;
import java.util.Collection;
import java.util.List;

/**
 * Серверная логика мода на Fabric: команды, чат, телеметрия.
 * Перенос из StardustMod (NeoForge) — логика идентична, шина другая.
 */
public final class StardustServerLifecycle {
    private StardustServerLifecycle() {}

    static void onServerStarting(MinecraftServer server) {
        if (server.isDedicatedServer()) {
            StardustMaintenance.start(server, StardustServerConfig.load(FabricLoader.getInstance().getConfigDir()));
        }
    }

    static void onServerStarted(MinecraftServer server) {
        // Новый мир в одиночке = новый MinecraftServer со своим tickCounter
        // (см. комментарий в NeoForge-версии).
        lastTelemetryTick = 0;
        telemetryTickNanos = 0;
        telemetryTickIntervalNanos = 0;
        lastTickNanos = 0;
        telemetryTickCount = 0;
        onlinePlayerNames = java.util.List.of();
        chatObserved = false;
        StardustTabIntegration.tryBootstrap();
        StardustFabricMod.LOGGER.info("Stardust chat: server={}, замена через ALLOW_CHAT_MESSAGE, формат=[бейдж ник] текст",
                server.isDedicatedServer() ? "dedicated" : "integrated");
    }

    static void registerCommands(CommandDispatcher<CommandSourceStack> dispatcher) {
        StardustItemCustomization.register(dispatcher);
        dispatcher.register(
            Commands.literal("stardust")
                .then(Commands.literal("refresh")
                    .requires(source -> Commands.LEVEL_MODERATORS.check(source.permissions()))
                    .executes(ctx -> {
                        StardustTabIntegration.refreshNow();
                        ctx.getSource().sendSuccess(() -> Component.literal("§aStardust: обновление кеша кастомизации запрошено."), true);
                        return 1;
                    })
                )
                .then(Commands.literal("reload")
                    .requires(source -> Commands.LEVEL_MODERATORS.check(source.permissions()))
                    .executes(ctx -> {
                        var config = StardustServerConfig.load(FabricLoader.getInstance().getConfigDir());
                        StardustMaintenance.reload(ctx.getSource().getServer(), config);
                        StardustTabIntegration.reloadConfig(config);
                        ctx.getSource().sendSuccess(() -> Component.literal("§aStardust: конфиг и telemetry token перечитаны."), true);
                        return 1;
                    })
                )
                .then(Commands.literal("end")
                    .requires(source -> Commands.LEVEL_MODERATORS.check(source.permissions()))
                    .executes(ctx -> {
                        boolean on = StardustEndPortalToggle.isEnabled();
                        ctx.getSource().sendSuccess(() -> Component.literal(on
                                ? "§aStardust: портал в Энд включён."
                                : "§cStardust: портал в Энд выключен."), false);
                        return 1;
                    })
                    .then(Commands.literal("status")
                        .executes(ctx -> {
                            boolean on = StardustEndPortalToggle.isEnabled();
                            ctx.getSource().sendSuccess(() -> Component.literal(on
                                    ? "§aStardust: портал в Энд включён."
                                    : "§cStardust: портал в Энд выключен."), false);
                            return 1;
                        })
                    )
                    .then(Commands.literal("on")
                        .executes(ctx -> {
                            StardustEndPortalToggle.setEnabled(true);
                            ctx.getSource().sendSuccess(() -> Component.literal("§aStardust: портал в Энд включён."), true);
                            return 1;
                        })
                    )
                    .then(Commands.literal("off")
                        .executes(ctx -> {
                            StardustEndPortalToggle.setEnabled(false);
                            ctx.getSource().sendSuccess(() -> Component.literal("§cStardust: портал в Энд выключен."), true);
                            return 1;
                        })
                    )
                )
        );
        registerPrivateMessage(dispatcher, "tell");
        registerPrivateMessage(dispatcher, "w");
        registerPrivateMessage(dispatcher, "msg");
        registerPrivateMessage(dispatcher, "whisper");
    }

    private static void registerPrivateMessage(CommandDispatcher<CommandSourceStack> dispatcher, String literal) {
        dispatcher.register(Commands.literal(literal)
                .requires(source -> source.getEntity() instanceof ServerPlayer)
                .then(Commands.argument("targets", EntityArgument.players())
                        .then(Commands.argument("message", MessageArgument.message())
                                .executes(ctx -> {
                                    Collection<ServerPlayer> targets = EntityArgument.getPlayers(ctx, "targets");
                                    MessageArgument.resolveChatMessage(ctx, "message", message ->
                                            sendPrivateMessages(ctx.getSource(), targets, message));
                                    return targets.size();
                                }))));
    }

    private static void sendPrivateMessages(CommandSourceStack source,
                                     Collection<ServerPlayer> targets,
                                     PlayerChatMessage message) {
        if (!(source.getEntity() instanceof ServerPlayer sender)) return;

        Component senderName = formatPlayerName(sender);
        for (ServerPlayer target : targets) {
            Component targetName = formatPlayerName(target);
            String text = message.signedContent();

            // Два явных system-сообщения, чтобы у отправителя был локальный эхо.
            sender.sendSystemMessage(formatPrivateMessage(false, targetName, text));
            if (target != sender) {
                target.sendSystemMessage(formatPrivateMessage(true, senderName, text));
                target.playSound(SoundEvents.EXPERIENCE_ORB_PICKUP, 1.0f, 1.0f);
            }
        }
    }

    /**
     * Обработка чата: false = не отправлять vanilla-сообщение (заменяем своим
     * форматом), true = пропустить замену. Текст — из SignedMessage
     * (Mojang-имя PlayerChatMessage): signedContent — подписанное содержимое.
     */
    static boolean onServerChat(PlayerChatMessage message, ServerPlayer sender) {
        if (!chatObserved) {
            chatObserved = true;
            String name = sender.getGameProfile().name();
            StardustFabricMod.LOGGER.info("Stardust chat: первый callback получен, customization={}, формат=[бейдж ник] текст (system broadcast)",
                    StardustTabIntegration.resolveAssignmentForName(name) != null ? "present" : "absent");
        }
        MutableComponent chatMessage = Component.empty()
                .append(Component.literal("[").withStyle(ChatFormatting.GRAY))
                .append(formatPlayerName(sender))
                .append(Component.literal("] ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(message.signedContent()));

        MinecraftServer server = sender.level().getServer();
        if (server != null) {
            server.getPlayerList().broadcastSystemMessage(chatMessage, false);
        }
        return false;
    }

    static Component formatPlayerName(ServerPlayer player) {
        String name = player.getGameProfile().name();
        StardustHttpProvider.Assignment assignment = StardustTabIntegration.resolveAssignmentForName(name);
        ClickEvent click = new ClickEvent.SuggestCommand("/w " + name + " ");

        MutableComponent result = Component.empty();
        String badgeText = StardustTabIntegration.resolveBadgeForName(name);
        if (!badgeText.isEmpty()) {
            result.append(withPlayerActions(
                    StardustChatNotifications.parseFormattedString(badgeText),
                    click,
                    badgeHover(assignment)));
        }
        result.append(withPlayerActions(
                StardustChatNotifications.parseFormattedString(StardustTabIntegration.resolveNameForChat(name)),
                click,
                nameHover(assignment)));
        return result;
    }

    private static Component withPlayerActions(Component component, ClickEvent click, Component tooltip) {
        return component.copy().withStyle(style -> style
                .withClickEvent(click)
                .withHoverEvent(new HoverEvent.ShowText(tooltip)));
    }

    private static Component badgeHover(StardustHttpProvider.Assignment assignment) {
        String badge = assignment == null || assignment.badge() == null ? "✦" : assignment.badge();
        String label = assignment != null && assignment.badgeLabel() != null && !assignment.badgeLabel().isBlank()
                ? assignment.badgeLabel() : "Бейдж игрока";
        String color = assignment == null ? null : assignment.badgeColor();
        boolean bold = assignment != null && assignment.badgeBold();
        String prefix = colorPrefix(color);
        String coloredBadge = prefix + (bold ? "&l" + badge + "&r" + prefix : badge) + " - " + label;
        String description = assignment != null && assignment.badgeDescription() != null
                && !assignment.badgeDescription().isBlank()
                ? assignment.badgeDescription() : "Персональный бейдж игрока";
        return hoverText(StardustChatNotifications.parseFormattedString(coloredBadge), description);
    }

    private static Component nameHover(StardustHttpProvider.Assignment assignment) {
        Component title;
        String description;
        if (assignment != null && assignment.gradientLabel() != null && !assignment.gradientLabel().isBlank()) {
            title = StardustChatNotifications.parseFormattedString(
                    StardustTabIntegration.formatGradient(assignment.gradientLabel(),
                            assignment.gradientStart(), assignment.gradientEnd(), assignment.gradientBold()));
            description = assignment.gradientDescription();
        } else {
            title = Component.literal("Цвет ника").withStyle(ChatFormatting.WHITE);
            description = "Цветной ник игрока";
        }
        return hoverText(title, description);
    }

    private static String colorPrefix(String color) {
        if (color == null || color.isBlank()) return "";
        String value = color.trim();
        if (value.startsWith("&#") || (value.startsWith("&") && value.length() == 2)) return value;
        if (value.startsWith("#")) return "&" + value;
        if (value.length() == 6) return "&#" + value;
        return value;
    }

    private static Component hoverText(Component title, String description) {
        String detail = description == null || description.isBlank() ? "Описание отсутствует" : description;
        return Component.empty()
                .append(title)
                .append(Component.literal("\n").withStyle(ChatFormatting.WHITE))
                .append(Component.literal(detail).withStyle(ChatFormatting.WHITE))
                .append(Component.literal("\n").withStyle(ChatFormatting.GRAY))
                .append(Component.literal("Нажмите, чтобы написать в ЛС").withStyle(ChatFormatting.GRAY));
    }

    static Component formatPrivateMessage(boolean incoming, Component playerName, String text) {
        int accent = incoming ? 0xD6B9FF : 0xA5D6EE;
        return Component.empty()
                .append(Component.literal("[ЛС]").withColor(accent).withStyle(ChatFormatting.BOLD))
                .append(Component.literal(incoming ? " ← " : " → ").withColor(accent))
                .append(playerName)
                .append(Component.literal(": ").withStyle(ChatFormatting.GRAY))
                .append(Component.literal(text).withStyle(ChatFormatting.WHITE));
    }

    // ─── Телеметрия (перенос из NeoForge-версии) ─────────────────────────────

    private static long lastTelemetryTick;
    private static long telemetryTickNanos;
    private static long telemetryTickIntervalNanos;
    private static long lastTickNanos;
    private static long telemetryTickCount;

    // Снимок публикуется серверным потоком; HTTP-поток получает immutable copy,
    // поэтому никакой гонки: read-side не видит мутации write-side.
    private static volatile java.util.List<String> onlinePlayerNames = java.util.List.of();
    private static boolean chatObserved;

    static Collection<String> onlinePlayerNames() {
        return onlinePlayerNames;
    }

    static void onServerStopped(MinecraftServer server) {
        onlinePlayerNames = java.util.List.of();
        StardustHttpProvider provider = StardustTabIntegration.getHttpProvider();
        if (provider != null) provider.stop();
    }

    static void onServerTick(MinecraftServer server) {
        StardustMaintenance.tick(server);
        // Снимок — immutable-список, публикуемый одной volatile-записью после
        // полной сборки: HTTP-поток никогда не видит полустёртый/полутный
        // список (мутация общего ArrayList давала ConcurrentModificationException).
        // Новый список создаём только когда ростер изменился — при стабильном
        // онлайне тик не аллоцирует ничего (исходный .toList() аллоцировал
        // каждый тик, ~20 раз/сек).
        var players = server.getPlayerList().getPlayers();
        if (!sameRoster(onlinePlayerNames, players)) {
            java.util.ArrayList<String> snapshot = new java.util.ArrayList<>(players.size());
            for (var p : players) {
                snapshot.add(p.getGameProfile().name());
            }
            onlinePlayerNames = java.util.Collections.unmodifiableList(snapshot);
        }
        // Телеметрия — только с выделенного сервера: одиночная игра (даже
        // открытая в LAN) — это клиентская машина, её TPS/MSPT не нужны
        // админке.
        if (!server.isDedicatedServer()) return;

        long now = System.nanoTime();
        if (lastTickNanos != 0) {
            telemetryTickNanos += now - lastTickNanos;
            telemetryTickIntervalNanos += now - lastTickNanos;
        }
        lastTickNanos = now;
        telemetryTickCount++;
        if (server.getTickCount() - lastTelemetryTick < 300) return;
        lastTelemetryTick = server.getTickCount();
        StardustHttpProvider provider = StardustTabIntegration.getHttpProvider();
        if (provider != null && telemetryTickCount > 1) {
            double mspt;
            double tps;
            double[] sparkStats = SparkTelemetry.poll();
            if (sparkStats != null) {
                mspt = sparkStats[0];
                tps = sparkStats[1];
            } else {
                mspt = (telemetryTickNanos / (double) telemetryTickCount) / 1_000_000.0;
                tps = Math.min(20.0, 1_000_000_000.0 / Math.max(1, telemetryTickIntervalNanos / telemetryTickCount));
            }
            provider.sendTelemetry(
                server.getPlayerList().getPlayers().stream().map(p -> p.getGameProfile().name()).toList(),
                tps, mspt);
            telemetryTickNanos = 0;
            telemetryTickIntervalNanos = 0;
            telemetryTickCount = 0;
            lastTickNanos = now;
        }
    }

    /**
     * Тот ли это ростер, что в опубликованном снимке. Порядок обхода
     * PlayerList (LinkedHashMap, порядок входа) стабилен, пока состав не
     * меняется, поэтому поэлементного сравнения достаточно; ложное «изменился»
     * всего лишь пересобирает снимок — корректность не зависит от порядка.
     */
    private static boolean sameRoster(java.util.List<String> snapshot,
                                      java.util.List<? extends ServerPlayer> players) {
        if (snapshot.size() != players.size()) return false;
        for (int i = 0; i < players.size(); i++) {
            if (!snapshot.get(i).equals(players.get(i).getGameProfile().name())) return false;
        }
        return true;
    }
}
