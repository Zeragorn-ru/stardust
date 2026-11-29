package dev.stardust.mod;

import com.google.gson.Gson;
import com.google.gson.JsonObject;
import net.minecraft.ChatFormatting;
import net.minecraft.network.chat.Component;
import net.minecraft.server.level.ServerPlayer;

import java.io.IOException;
import java.io.Reader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Map;
import java.util.UUID;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Тумблер портала в Энд: /stardust end on|off|status.
 *
 * <p>Состояние хранится в config/stardust/end_portal.json и переживает
 * рестарт. Отключение работает через EndPortalBlockMixin: в Оверворде
 * (и любом другом измерении, кроме самого Энда) игрок не «заходит»
 * в портал и получает сообщение «Энд отключён». Выход ИЗ Энда всегда
 * разрешён, чтобы никто не застрял. Spectator-игроков ваниль и так
 * не телепортирует — им сообщение не шлём.</p>
 */
public final class StardustEndPortalToggle {
    private static final Gson GSON = new Gson();
    private static final String FILE_NAME = "end_portal.json";
    /** Повторное сообщение игроку, стоящему в портале, не чаще раза в секунду. */
    private static final long NOTIFY_INTERVAL_TICKS = 20;

    private static volatile boolean enabled = true;
    private static Path file;
    private static final Map<UUID, Long> lastNotifyTick = new ConcurrentHashMap<>();

    private StardustEndPortalToggle() {}

    /** Ленивое чтение при старте: config/stardust/end_portal.json. Отсутствие файла = включён (ваниль). */
    static void init(Path configDir) {
        file = configDir.resolve("stardust").resolve(FILE_NAME);
        if (Files.notExists(file)) {
            write();
            return;
        }
        try (Reader reader = Files.newBufferedReader(file, StandardCharsets.UTF_8)) {
            JsonObject json = GSON.fromJson(reader, JsonObject.class);
            enabled = json == null || !json.has("enabled") || json.get("enabled").getAsBoolean();
        } catch (Exception e) {
            StardustFabricMod.LOGGER.warn("Stardust end portal: не удалось прочитать {} ({})", file, e.toString());
            enabled = true;
        }
        StardustFabricMod.LOGGER.info("Stardust end portal: portal={}", enabled ? "on" : "off");
    }

    public static boolean isEnabled() {
        return enabled;
    }

    public static synchronized void setEnabled(boolean value) {
        enabled = value;
        write();
    }

    private static void write() {
        if (file == null) return;
        try {
            Files.createDirectories(file.getParent());
            JsonObject json = new JsonObject();
            json.addProperty("enabled", enabled);
            Files.writeString(file, GSON.toJson(json), StandardCharsets.UTF_8);
        } catch (IOException e) {
            StardustFabricMod.LOGGER.warn("Stardust end portal: не удалось записать {} ({})", file, e.toString());
        }
    }

    /** Красный текст «Энд отключён» в actionbar — не чаще NOTIFY_INTERVAL_TICKS, чтобы не спамить каждый тик. */
    public static void notifyBlocked(ServerPlayer player) {
        long now = player.level().getGameTime();
        Long last = lastNotifyTick.get(player.getUUID());
        if (last != null && now - last < NOTIFY_INTERVAL_TICKS) return;
        lastNotifyTick.put(player.getUUID(), now);
        player.sendOverlayMessage(Component.literal("Энд отключён").withStyle(ChatFormatting.RED));
    }

    static void forgetPlayer(UUID uuid) {
        lastNotifyTick.remove(uuid);
    }
}
