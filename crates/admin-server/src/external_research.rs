//! Поиск образца на мод-хостингах перед AI-проверкой.
//!
//! Модель видит только дайджест файла; по имени файла мы ищем совпадения
//! на Modrinth и CurseForge и подкладываем топ-результаты в промпт. Так
//! аналитик-модель отличает легитимный известный мод от самоделки или
//! подмены и может вернуть ссылку на источник.

use crate::Shared;

/// Сколько совпадений с каждого хостинга уходит модели.
const HITS_PER_SOURCE: usize = 3;

/// Имя файла без расширения и хвоста версии: `sodium-0.6.5+mc1.21.4.jar` →
/// `sodium`, `jei-1.21.4-forge-19.21.0.jar` → `jei`. Ищем первый разделитель,
/// после которого начинается версия (цифра или `mc`), и режем с него.
fn candidate_query(filename: &str) -> Option<String> {
    // Ищем только моды (.jar) и паки (.zip) — текстовые дайджест-файлы
    // вроде pack.mcmeta не являются образцами.
    let stem = if filename.ends_with(".jar") || filename.ends_with(".zip") {
        &filename[..filename.len() - 4]
    } else {
        return None;
    };
    // Позиция хвоста версии: -1.21 / +1.21 / _1.21 / -mc1.21 / +mc1.21.
    let cut = stem
        .char_indices()
        .find(|(index, ch)| {
            matches!(ch, '-' | '+' | '_')
                && stem[index + ch.len_utf8()..]
                    .chars()
                    .next()
                    .is_some_and(|next| next.is_ascii_digit() || next == 'm' || next == 'v')
        })
        .map(|(index, _)| index)
        .unwrap_or(stem.len());
    let name = &stem[..cut];
    let cleaned: String = name.chars().filter(|ch| ch.is_ascii_alphanumeric()).collect();
    if cleaned.len() < 3 {
        return None;
    }
    Some(cleaned)
}

/// Текстовый блок «Поиск на хостингах» для промпта; пустая строка — искать
/// нечего (не мод/ресурспак, короткое имя, хостинги недоступны).
pub async fn research_file(state: &Shared, kind: &str, filename: &str) -> String {
    if kind != "mod" && kind != "resourcepack" && kind != "shader" {
        return String::new();
    }
    let Some(query) = candidate_query(filename) else {
        return String::new();
    };

    let mut sections = Vec::new();

    // Modrinth открытый — ищем всегда (шейдеры — по своему project_type).
    if let Ok(hits) = crate::mods::modrinth_lookup(state, kind, &query).await {
        if !hits.is_empty() {
            let lines = hits
                .iter()
                .take(HITS_PER_SOURCE)
                .map(|hit| {
                    format!(
                        "- {} (slug: {}): {} — {}",
                        hit.title, hit.slug, hit.author, hit.description
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("Modrinth:\n{lines}"));
        }
    }

    // CurseForge только при наличии ключа; ошибка ключа — не повод валить анализ.
    if let Ok(hits) = crate::mods::curseforge_lookup(state, kind, &query).await {
        if !hits.is_empty() {
            let lines = hits
                .iter()
                .take(HITS_PER_SOURCE)
                .map(|hit| {
                    format!(
                        "- {} (slug: {}): {} — {}",
                        hit.title, hit.slug, hit.author, hit.description
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("CurseForge:\n{lines}"));
        }
    }

    if sections.is_empty() {
        format!(
            "Известных совпадений с «{query}» на хостингах нет — проверь дайджест \
             внимательнее: возможно, это самоделка или переименованный чужой мод."
        )
    } else {
        format!(
            "Найдены совпадения с «{query}» на хостингах — сверь, соответствует ли \
             дайджест заявленной функции:\n\n{}",
            sections.join("\n\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::candidate_query;

    #[test]
    fn candidate_query_strips_versions_and_loaders() {
        assert_eq!(candidate_query("sodium-0.6.5+mc1.21.4.jar").as_deref(), Some("sodium"));
        assert_eq!(candidate_query("fabric-api-0.119.4+1.21.4.jar").as_deref(), Some("fabricapi"));
        assert_eq!(candidate_query("JustEnoughItems-19.21.2.312.jar").as_deref(), Some("JustEnoughItems"));
        assert_eq!(candidate_query("jei-1.21.4-forge-19.21.0.246.jar").as_deref(), Some("jei"));
        assert_eq!(candidate_query("notenoughanimations.jar").as_deref(), Some("notenoughanimations"));
        assert_eq!(candidate_query("ab.zip").as_deref(), None);
        assert_eq!(candidate_query("pack.mcmeta").as_deref(), None);
    }
}
