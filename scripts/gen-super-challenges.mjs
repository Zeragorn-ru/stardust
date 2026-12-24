#!/usr/bin/env node
// Генератор каталога сверхвызовов: crates/admin-server/data/super-challenges.json.
//
// Модалка «Сверхвызовов» в лидерборде лендинга показывает игроку выполненные
// вызовы (название + описание). Backend отдаёт их одним запросом
// (`/public/super-challenges/:username`, список ID игрока + метаданные из
// каталога ниже). Каталог — статические данные в бекенде; этот скрипт нужен
// только чтобы перегенерировать его из актуальных данных мода, в рантайме
// от мода ничего не зависит. Источник данных — Fabric-мод (из сети ничего
// не скачивается):
//   - crates/admin-server/src/minecraft_advancements.rs — канонический список ID
//     (SUPER_CHALLENGES), каталог строится строго по нему;
//   - stardust-mod-fabric/src/main/resources/data/blazeandcave/advancement/challenges/*.json
//     — заголовки, описания и цвет описаний вызовов;
//   - stardust-mod-fabric/src/main/resources/assets/minecraft/lang/ru_ru.json
//     — русские переводы (ключи-переводы вида "Immortal" резолвятся по нему).
//
// `minecraft:nether/all_effects` в моде не определён (ванильное достижение,
// Modrinth-страница BACP упоминает его как исключение), поэтому его строки
// захардкожены ниже и сверены с официальным ru_ru 26.2 (asset index Mojang).
//
// Запуск: node scripts/gen-super-challenges.mjs
// Зависимостей нет — только встроенные модули Node.

import { readFileSync, writeFileSync } from "node:fs";
import { resolve, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(fileURLToPath(new URL(".", import.meta.url)), "..");
const CHALLENGES_DIR = join(
  ROOT,
  "stardust-mod-fabric/src/main/resources/data/blazeandcave/advancement/challenges",
);
const LANG_PATH = join(
  ROOT,
  "stardust-mod-fabric/src/main/resources/assets/minecraft/lang/ru_ru.json",
);
const ADVANCEMENTS_RS = join(
  ROOT,
  "crates/admin-server/src/minecraft_advancements.rs",
);
const OUT_PATH = join(ROOT, "crates/admin-server/data/super-challenges.json");

// Ванильный вызов: в моде отсутствует, строки из официального ru_ru 26.2.
const VANILLA_ENTRIES = {
  "minecraft:nether/all_effects": {
    title: "Невозможное возможно!",
    description: "Испытайте все возможные эффекты одновременно",
    // Ванильное описание дефолтного цвета — серый.
    color: "#aaaaaa",
  },
};

// Легаси-имена цветов Minecraft в hex (в данных мода встречается light_purple).
const LEGACY_COLORS = {
  black: "#000000",
  dark_blue: "#0000aa",
  dark_green: "#00aa00",
  dark_aqua: "#00aaaa",
  dark_red: "#aa0000",
  dark_purple: "#aa00aa",
  gold: "#ffaa00",
  gray: "#aaaaaa",
  dark_gray: "#555555",
  blue: "#5555ff",
  green: "#55ff55",
  aqua: "#55ffff",
  red: "#ff5555",
  light_purple: "#ff55ff",
  yellow: "#ffff55",
  white: "#ffffff",
};

const lang = JSON.parse(readFileSync(LANG_PATH, "utf8"));

// Список ID парсим из SUPER_CHALLENGES в admin-server — единственный источник
// правды для backend; если мода/списка не совпали, каталог честно покажет пробел.
const rsSource = readFileSync(ADVANCEMENTS_RS, "utf8");
const block = rsSource.match(/SUPER_CHALLENGES: &\[&str\] = &\[(.*?)\];/s)?.[1];
if (!block) {
  console.error(`Не нашёл SUPER_CHALLENGES в ${ADVANCEMENTS_RS}`);
  process.exit(1);
}
const ids = [...block.matchAll(/"([^"]+)"/g)].map((m) => m[1]);

/** Текстовый компонент достижений: translate → перевод из ru_ru, text → как есть. */
function componentText(node) {
  if (!node || typeof node !== "object") return "";
  if (typeof node.translate === "string") {
    return typeof lang[node.translate] === "string" ? lang[node.translate] : node.translate;
  }
  return typeof node.text === "string" ? node.text : "";
}

function normalizeColor(value) {
  if (typeof value !== "string") return null;
  if (/^#[0-9a-fA-F]{6}$/.test(value)) return value.toLowerCase();
  return LEGACY_COLORS[value.toLowerCase()] ?? null;
}

const challenges = {};
const missing = [];

for (const id of ids) {
  if (VANILLA_ENTRIES[id]) {
    challenges[id] = { ...VANILLA_ENTRIES[id] };
    continue;
  }
  const prefix = "blazeandcave:challenges/";
  if (!id.startsWith(prefix)) {
    missing.push(`${id}: неизвестный источник (ожидается blazeandcave:challenges/*)`);
    continue;
  }
  const path = join(CHALLENGES_DIR, `${id.slice(prefix.length)}.json`);
  let data;
  try {
    data = JSON.parse(readFileSync(path, "utf8"));
  } catch {
    missing.push(`${id}: нет файла ${path}`);
    continue;
  }
  const display = data.display ?? {};
  const title = componentText(display.title);
  const description = componentText(display.description);
  if (!title || !description) missing.push(`${id}: пустые title/description`);
  const entry = { title, description };
  const color = normalizeColor(display.description?.color);
  if (color) entry.color = color;
  challenges[id] = entry;
}

writeFileSync(OUT_PATH, `${JSON.stringify({ challenges }, null, 2)}\n`);
console.log(`Записан ${OUT_PATH}: ${Object.keys(challenges).length} вызовов из ${ids.length} в списке.`);
if (missing.length) {
  console.error(`Пробелы (${missing.length}):`);
  for (const line of missing) console.error(`  - ${line}`);
  process.exit(1);
}