package dev.stardust.mod;

import java.nio.file.Files;
import java.nio.file.Path;

/**
 * CPU steal time хоста для TAB-плейсхолдера %st%.
 *
 * <p>Читает первую строку /proc/stat («cpu  user nice system idle iowait
 * irq softirq steal guest guest_nice») и считает долю steal-тиков
 * (8-е поле) от прироста всех тиков между вызовами. Steal time — тики,
 * когда виртуалка хотела исполняться, но гипервизор отдал CPU соседу:
 * на VPS это индикатор шумных соседей. В контейнере pterodactyl /proc/stat
 * показывает статистику физического хоста — то, что и нужно.</p>
 *
 * <p>На машинах без /proc/stat (macOS, Windows-клиент) возвращает пустую
 * строку — плейсхолдер просто не выводит ничего.</p>
 */
public final class StardustStealTime {
    private static long prevTotal = -1;
    private static long prevSteal = -1;

    private StardustStealTime() {}

    /** «2.3» (без %, число) или пустая строка, если /proc/stat недоступен или это первый замер. */
    public static synchronized String sample() {
        Path proc = Path.of("/proc/stat");
        if (!Files.isReadable(proc)) return "";
        try {
            String cpuLine = Files.readString(proc).lines().findFirst().orElse("");
            String[] parts = cpuLine.trim().split("\\s+");
            // fields: cpu user nice system idle iowait irq softirq steal guest guest_nice
            if (parts.length < 9 || !"cpu".equals(parts[0])) return "";

            long total = 0;
            for (int i = 1; i <= 8; i++) {
                total += Long.parseLong(parts[i]);
            }
            long steal = Long.parseLong(parts[8]);

            if (prevTotal < 0 || total <= prevTotal) {
                prevTotal = total;
                prevSteal = steal;
                return "";
            }
            long dTotal = total - prevTotal;
            long dSteal = steal - prevSteal;
            prevTotal = total;
            prevSteal = steal;

            double percent = dSteal * 100.0 / dTotal;
            return String.format("%.1f", percent);
        } catch (Exception e) {
            return "";
        }
    }
}
