package dev.stardust.mod;

import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import net.minecraft.network.chat.Component;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.regex.Pattern;

/** Опрос auth-сервера и локальная проверка допуска, общие для обоих загрузчиков. */
public final class StardustMaintenance {
    private static final Logger LOGGER = LoggerFactory.getLogger("Stardust");
    private static final String ENDPOINT = "/api/server/maintenance";
    private static final Duration TIMEOUT = Duration.ofSeconds(4);
    private static final long ADMINS_TTL_NANOS = Duration.ofMinutes(1).toNanos();
    private static final Pattern COMPACT_UUID = Pattern.compile("[0-9a-fA-F]{32}");
    private static final View OPEN = new View(null, Set.of());
    private static final View CHECKING = new View("Проверяем режим техработ. Попробуйте подключиться чуть позже.", Set.of());
    private static volatile StardustMaintenance current;

    private final MinecraftServer server;
    private final HttpClient http = HttpClient.newBuilder().connectTimeout(TIMEOUT).build();
    private final ScheduledExecutorService worker = Executors.newSingleThreadScheduledExecutor(task -> {
        Thread thread = new Thread(task, "stardust-maintenance");
        thread.setDaemon(true);
        return thread;
    });

    private volatile State state = new State(false, null);
    private ScheduledFuture<?> pollTask;
    private long generation;
    private String lastFailure;
    private boolean stopped;
    // Используется только на серверном потоке; сравниваем правила, а не время опроса.
    private View applied = OPEN;

    private StardustMaintenance(MinecraftServer server) {
        this.server = server;
    }

    static void start(MinecraftServer server, StardustServerConfig config) {
        if (!server.isDedicatedServer()) return;
        StardustMaintenance maintenance = new StardustMaintenance(server);
        maintenance.configure(config);
        current = maintenance;
    }

    static void reload(MinecraftServer server, StardustServerConfig config) {
        StardustMaintenance maintenance = forServer(server);
        if (maintenance != null) maintenance.configure(config);
    }

    static void stop(MinecraftServer server) {
        StardustMaintenance maintenance = forServer(server);
        if (maintenance == null) return;
        current = null;
        maintenance.shutdown();
    }

    private static StardustMaintenance forServer(MinecraftServer server) {
        StardustMaintenance maintenance = current;
        return maintenance != null && maintenance.server == server ? maintenance : null;
    }

    /** Вызывается только если vanilla уже разрешила вход. */
    public static Component loginDenial(MinecraftServer server, UUID profileId) {
        StardustMaintenance maintenance = forServer(server);
        if (maintenance == null) return null;
        UUID authenticatedId = server.usesAuthentication() ? profileId : null;
        return maintenance.state.view(System.nanoTime()).denial(authenticatedId);
    }

    static void tick(MinecraftServer server) {
        StardustMaintenance maintenance = forServer(server);
        if (maintenance == null) return;
        View view = maintenance.state.activeView(System.nanoTime());
        if (view.equals(maintenance.applied)) return;
        maintenance.applied = view;
        if (view.message() == null) return;
        for (ServerPlayer player : List.copyOf(server.getPlayerList().getPlayers())) {
            enforce(server, player, view);
        }
    }

    static void onJoin(MinecraftServer server, ServerPlayer player) {
        // Закрывает окно между canPlayerLogin и фактическим появлением игрока.
        StardustMaintenance maintenance = forServer(server);
        if (maintenance != null) enforce(server, player, maintenance.state.activeView(System.nanoTime()));
    }

    private static void enforce(MinecraftServer server, ServerPlayer player, View view) {
        UUID authenticatedId = server.usesAuthentication() ? player.getUUID() : null;
        Component reason = view.denial(authenticatedId);
        if (reason != null && player.connection.isAcceptingMessages()) player.connection.disconnect(reason);
    }

    private synchronized void configure(StardustServerConfig config) {
        long requestGeneration = ++generation;
        if (pollTask != null) pollTask.cancel(true);
        lastFailure = null;
        String token = config.serverToken();
        // Перезагрузка не отменяет подтверждённый режим; ответы от старого
        // запроса игнорируются.
        state = new State(!token.isBlank(), state.snapshot());
        if (token.isBlank()) {
            LOGGER.warn("Stardust: проверка техработ отключена — серверный токен не задан.");
            return;
        }
        pollTask = worker.scheduleWithFixedDelay(
                () -> poll(config.authUrl(), token, requestGeneration), 0, 5, TimeUnit.SECONDS);
    }

    private synchronized void shutdown() {
        stopped = true;
        worker.shutdownNow();
        http.shutdownNow();
    }

    private void poll(String authUrl, String token, long requestGeneration) {
        try {
            HttpRequest request = HttpRequest.newBuilder(URI.create(authUrl.replaceFirst("/+$", "") + ENDPOINT))
                    .timeout(TIMEOUT)
                    .header("Authorization", "Bearer " + token)
                    .header("Accept", "application/json")
                    .GET().build();
            HttpResponse<String> response = http.send(request, HttpResponse.BodyHandlers.ofString(StandardCharsets.UTF_8));
            int status = response.statusCode();
            if (status == 200) {
                accept(requestGeneration, parse(response.body(), System.nanoTime()));
            } else {
                failed(requestGeneration, "HTTP " + status);
            }
        } catch (InterruptedException exception) {
            Thread.currentThread().interrupt();
        } catch (IOException | RuntimeException exception) {
            // Не пишем URL, заголовки и тело ответа в лог.
            failed(requestGeneration, exception.getClass().getSimpleName());
        }
    }

    private synchronized void accept(long requestGeneration, Snapshot snapshot) {
        if (stopped || requestGeneration != generation) return;
        Snapshot previous = state.snapshot();
        state = new State(true, snapshot);
        lastFailure = null;
        if (previous == null || previous.enabled() != snapshot.enabled()) {
            LOGGER.info("Stardust: техработы {}.", snapshot.enabled() ? "включены" : "выключены");
        }
    }

    private synchronized void failed(long requestGeneration, String reason) {
        if (stopped || requestGeneration != generation || reason.equals(lastFailure)) return;
        lastFailure = reason;
        LOGGER.warn("Stardust: проверка техработ не удалась ({}); состояние не изменено.", reason);
    }

    static Snapshot parse(String body, long now) {
        JsonObject object = JsonParser.parseString(body).getAsJsonObject();
        JsonElement enabled = object.get("enabled");
        JsonElement comment = object.get("comment");
        if (enabled == null || !enabled.isJsonPrimitive() || !enabled.getAsJsonPrimitive().isBoolean()
                || comment == null || !comment.isJsonPrimitive() || !comment.getAsJsonPrimitive().isString()) {
            throw new IllegalArgumentException("Некорректный ответ о техработах");
        }
        Set<UUID> admins = new HashSet<>();
        for (JsonElement entry : object.getAsJsonArray("adminUuids")) {
            if (!entry.isJsonPrimitive() || !entry.getAsJsonPrimitive().isString()) {
                throw new IllegalArgumentException("Некорректный UUID админа");
            }
            String id = entry.getAsString();
            if (!COMPACT_UUID.matcher(id).matches()) throw new IllegalArgumentException("Некорректный UUID админа");
            admins.add(UUID.fromString(id.substring(0, 8) + "-" + id.substring(8, 12) + "-"
                    + id.substring(12, 16) + "-" + id.substring(16, 20) + "-" + id.substring(20)));
        }
        String message = "Сейчас проводятся техработы.";
        if (!comment.getAsString().isBlank()) message += "\n" + comment.getAsString();
        return new Snapshot(enabled.getAsBoolean(), new View(message, Set.copyOf(admins)), new View(message, Set.of()), now);
    }

    record Snapshot(boolean enabled, View fresh, View expired, long receivedAt) {}

    record State(boolean configured, Snapshot snapshot) {
        View view(long now) {
            return configured && snapshot == null ? CHECKING : activeView(now);
        }

        View activeView(long now) {
            if (!configured || snapshot == null || !snapshot.enabled()) return OPEN;
            // Истекают только исключения для админов, не сам режим техработ.
            return now - snapshot.receivedAt() < ADMINS_TTL_NANOS ? snapshot.fresh() : snapshot.expired();
        }
    }

    record View(String message, Set<UUID> admins) {
        Component denial(UUID authenticatedId) {
            if (message == null || (authenticatedId != null && admins.contains(authenticatedId))) return null;
            return Component.literal(message);
        }
    }
}
