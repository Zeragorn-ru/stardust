package dev.stardust.mod;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientLifecycleEvents;
import net.fabricmc.fabric.api.client.event.lifecycle.v1.ClientTickEvents;
import net.fabricmc.loader.api.FabricLoader;
import net.minecraft.client.CloudStatus;
import net.minecraft.client.GraphicsPreset;
import net.minecraft.client.InactivityFpsLimit;
import net.minecraft.client.Minecraft;
import net.minecraft.client.OptionInstance;
import net.minecraft.client.PreferredGraphicsApi;
import net.minecraft.util.StringRepresentable;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Properties;

/**
 * Клиентская телеметрия: FPS-сэмплы, настройки графики, шейдерпаки.
 *
 * <p>Файл {@code stardust-client-telemetry.json} в gameDir читает лаунчер
 * после завершения сессии (вместе с {@code stardust-crash-marker.json}),
 * добавляет железо/сборку и отправляет на бэкенд. Формат полей —
 * camelCase, зеркалит protocol::ClientTelemetryReport (fps / videoSettings /
 * shaders); recorded_at и hardware лаунчер дописывает сам.</p>
 *
 * <p>Счётчик тиков и аккумулятор FPS живут между клиентскими тиками;
 * на каждый тик опрашиваем {@link Minecraft#getFps()} — значением за
 * последнюю секунду, которое ванильный счётчик кадров уже сгладил.
 * Сэмплы пишутся раз в секунду, чтобы файл не рос и статистика была
 * честной по времени.</p>
 */
final class StardustClientTelemetry {
    private static final Path FILE = FabricLoader.getInstance().getGameDir()
            .resolve("stardust-client-telemetry.json");
    /// Сэмпл каждые N тиков (20 тиков = 1 сек).
    private static final int SAMPLE_INTERVAL_TICKS = 20;
    /// Максимум шейдерпаков в списке (не тащим десятки имён).
    private static final int MAX_INSTALLED_PACKS = 20;

    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().create();

    private static volatile boolean installed;
    private static volatile int tickCounter;
    private static volatile long sessionStartMillis;

    /// Агрегат FPS за сессию: min/max по секундам, сумма для среднего.
    private static volatile long fpsSampleCount;
    private static volatile long fpsSampleSum;
    private static volatile int fpsSampleMin = Integer.MAX_VALUE;
    private static volatile int fpsSampleMax;

    private StardustClientTelemetry() {}

    static synchronized void install() {
        if (installed) {
            return;
        }
        installed = true;
        sessionStartMillis = System.currentTimeMillis();

        ClientLifecycleEvents.CLIENT_STOPPING.register(client -> writeSnapshot());

        ClientTickEvents.END_CLIENT_TICK.register(client -> {
            tickCounter++;
            if (tickCounter % SAMPLE_INTERVAL_TICKS != 0) {
                return;
            }
            recordFpsSample(Minecraft.getInstance().getFps());
        });
    }

    /// Район FPS-сэмпла: ванильный счётчик кадров за последнюю секунду.
    private static void recordFpsSample(int fps) {
        if (fps <= 0) {
            return;
        }
        synchronized (StardustClientTelemetry.class) {
            fpsSampleCount++;
            fpsSampleSum += fps;
            if (fps < fpsSampleMin) {
                fpsSampleMin = fps;
            }
            if (fps > fpsSampleMax) {
                fpsSampleMax = fps;
            }
        }
    }

    /// Пишет файл телеметрии. Без FPS (мод не тикал, краш на старте) тоже
    /// пишем: лаунчер собирает окружение и по такому отчёту.
    private static void writeSnapshot() {
        try {
            Files.createDirectories(FILE.getParent());
            Files.writeString(FILE, GSON.toJson(buildSnapshot()), StandardCharsets.UTF_8);
        } catch (IOException e) {
            StardustFabricMod.LOGGER.warn("Failed to write client telemetry", e);
        }
    }

    private static Map<String, Object> buildSnapshot() {
        Map<String, Object> root = new LinkedHashMap<>();
        long now = System.currentTimeMillis();
        root.put("sessionStartMillis", sessionStartMillis);
        root.put("sessionEndMillis", now);
        root.put("sessionDurationSeconds", Math.max(0, (now - sessionStartMillis) / 1000));
        root.put("fps", fpsSection());
        root.put("videoSettings", videoSettings());
        root.put("shaders", shaderSection());
        return root;
    }

    private static Map<String, Object> fpsSection() {
        Map<String, Object> fps = new LinkedHashMap<>();
        long count;
        long sum;
        int min;
        int max;
        synchronized (StardustClientTelemetry.class) {
            count = fpsSampleCount;
            sum = fpsSampleSum;
            min = fpsSampleMin;
            max = fpsSampleMax;
        }
        fps.put("samplesCount", count);
        if (count > 0) {
            fps.put("avgFps", (double) sum / count);
            fps.put("minFps", min == Integer.MAX_VALUE ? null : min);
            fps.put("maxFps", max);
        }
        return fps;
    }

    /// Внутриигровые настройки графики. Имена ключей совпадают с
    /// options.txt (renderDistance, maxFps, ...) для простоты сопоставления.
    private static Map<String, Object> videoSettings() {
        Map<String, Object> settings = new LinkedHashMap<>();
        Minecraft client = Minecraft.getInstance();
        if (client == null || client.options == null) {
            return settings;
        }
        settings.put("renderDistance", client.options.renderDistance().get());
        settings.put("simulationDistance", client.options.simulationDistance().get());
        settings.put("maxFps", client.options.framerateLimit().get());
        settings.put("enableVsync", client.options.enableVsync().get());
        settings.put("graphicsPreset", name(client.options.graphicsPreset().get()));
        settings.put("preferredGraphicsBackend", name(client.options.preferredGraphicsBackend().get()));
        settings.put("inactivityFpsLimit", name(client.options.inactivityFpsLimit().get()));
        settings.put("cloudStatus", name(client.options.cloudStatus().get()));
        settings.put("cloudRange", client.options.cloudRange().get());
        settings.put("entityDistanceScaling", client.options.entityDistanceScaling().get());
        settings.put("biomeBlendRadius", client.options.biomeBlendRadius().get());
        settings.put("mipmapLevels", client.options.mipmapLevels().get());
        settings.put("maxAnisotropyBit", client.options.maxAnisotropyBit().get());
        settings.put("textureFiltering", name(client.options.textureFiltering().get()));
        settings.put("ambientOcclusion", client.options.ambientOcclusion().get());
        settings.put("cutoutLeaves", client.options.cutoutLeaves().get());
        settings.put("entityShadows", client.options.entityShadows().get());
        settings.put("improvedTransparency", client.options.improvedTransparency().get());
        settings.put("particles", name(client.options.particles().get()));
        settings.put("weatherRadius", client.options.weatherRadius().get());
        settings.put("prioritizeChunkUpdates", name(client.options.prioritizeChunkUpdates().get()));
        settings.put("fullscreen", client.options.fullscreen().get());
        settings.put("exclusiveFullscreen", client.options.exclusiveFullscreen().get());
        settings.put("guiScale", client.options.guiScale().get());
        settings.put("gamma", client.options.gamma().get());
        return settings;
    }

    /// Строковое значение enum-опции (как в options.txt) или toString.
    private static String name(Object enumValue) {
        if (enumValue instanceof StringRepresentable representable) {
            return representable.getSerializedName();
        }
        return String.valueOf(enumValue).toLowerCase(Locale.ROOT);
    }

    /// Шейдеры: активный пак из config/iris.properties + каталог shaderpacks/.
    /// Список настроек пака берём лениво — файл <pack>.txt появляется только
    /// если игрок менял пресет из экрана настроек шейдерпака.
    private static Map<String, Object> shaderSection() {
        Map<String, Object> shaders = new LinkedHashMap<>();
        Path gameDir = FabricLoader.getInstance().getGameDir();
        Properties iris = loadProperties(gameDir.resolve("config/iris.properties"));
        boolean enabled = Boolean.parseBoolean(iris.getProperty("enableShaders", "false"));
        String pack = iris.getProperty("shaderPack");
        shaders.put("enabled", enabled);
        shaders.put("activePack", (pack != null && !pack.isBlank() && !"OFF".equals(pack)) ? pack : null);
        shaders.put("packOptions", packOptions(gameDir.resolve("shaderpacks").resolve(pack + ".txt")));
        shaders.put("installedPacks", installedPacks(gameDir.resolve("shaderpacks")));
        return shaders;
    }

    private static Properties loadProperties(Path path) {
        Properties properties = new Properties();
        if (Files.isRegularFile(path)) {
            try (var reader = Files.newBufferedReader(path, StandardCharsets.UTF_8)) {
                properties.load(reader);
            } catch (IOException e) {
                StardustFabricMod.LOGGER.warn("Failed to read {}", path, e);
            }
        }
        return properties;
    }

    /// Настройки шейдерпака: pairs ключ=значение из <pack>.txt.
    private static Map<String, Object> packOptions(Path optionsPath) {
        Map<String, Object> options = new LinkedHashMap<>();
        Properties properties = loadProperties(optionsPath);
        for (String key : properties.stringPropertyNames()) {
            options.put(key, properties.getProperty(key));
        }
        return options;
    }

    /// Имена .zip/.json шейдерпаков в каталоге (вспомогательные файлы
    /// лаунчера — иконки и txt-настройки — не считаем паками).
    private static List<String> installedPacks(Path dir) {
        List<String> names = new ArrayList<>();
        if (!Files.isDirectory(dir)) {
            return names;
        }
        try (DirectoryStream<Path> entries = Files.newDirectoryStream(dir)) {
            for (Path entry : entries) {
                String name = entry.getFileName().toString();
                if (Files.isRegularFile(entry) && (name.endsWith(".zip") || name.endsWith(".json"))) {
                    names.add(name);
                    if (names.size() >= MAX_INSTALLED_PACKS) {
                        break;
                    }
                }
            }
        } catch (IOException e) {
            StardustFabricMod.LOGGER.warn("Failed to list shaderpacks", e);
        }
        return names;
    }
}
