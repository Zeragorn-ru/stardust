//! Каталог сверхвызовов: заголовки, описания и цвета из данных Fabric-мода
//! BlazeandCave. Файл `data/super-challenges.json` генерируется скриптом
//! `scripts/gen-super-challenges.mjs` из `tier:"super_challenge"` функций
//! наград мода и вкомпилируется через `include_str!` — на проде никаких
//! рантайм-файлов не нужно.
//!
//! Пересинхронизация после обновления мода или списка `SUPER_CHALLENGES` в
//! `minecraft_advancements.rs`: `node scripts/gen-super-challenges.mjs`.
//! Тест `catalog_covers_all_super_challenges` ловит рассинхрон на этапе CI.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct CatalogFile {
    challenges: HashMap<String, CatalogEntry>,
}

#[derive(Debug, Deserialize)]
struct CatalogEntry {
    title: String,
    description: String,
    color: String,
}

static CATALOG: OnceLock<CatalogFile> = OnceLock::new();

fn catalog() -> &'static CatalogFile {
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../data/super-challenges.json"))
            .expect("data/super-challenges.json повреждён — перегенерируй scripts/gen-super-challenges.mjs")
    })
}

/// Заголовок, описание и цвет вызова по его advancement-ID. `None`, если ID
/// не в каталоге — вызывающий сам решает, что показывать (например, сырой ID).
pub(crate) fn lookup(id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    catalog()
        .challenges
        .get(id)
        .map(|entry| {
            (
                entry.title.as_str(),
                entry.description.as_str(),
                entry.color.as_str(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каждый ID из `SUPER_CHALLENGES` обязан быть в каталоге: иначе модалка
    /// лендинга покажет сырой ID вместо названия. Ловит рассинхрон списка с
    /// сгенерированным JSON.
    #[test]
    fn catalog_covers_all_super_challenges() {
        for id in crate::minecraft_advancements::SUPER_CHALLENGES {
            assert!(
                catalog().challenges.contains_key(*id),
                "сверхвызов {id} нет в data/super-challenges.json — перегенерируй каталог"
            );
        }
    }

    /// Каталог не должен содержать мусорных записей (пустые заголовок/описание).
    #[test]
    fn catalog_entries_are_filled() {
        for (id, entry) in &catalog().challenges {
            assert!(!entry.title.trim().is_empty(), "пустой заголовок у {id}");
            assert!(
                !entry.description.trim().is_empty(),
                "пустое описание у {id}"
            );
        }
    }
}