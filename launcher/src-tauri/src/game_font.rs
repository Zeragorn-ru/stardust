//! Глифы ника из локального клиента Minecraft. Не распаковываем JAR целиком
//! и не держим полный Unicode-атлас в памяти.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek};
use std::path::Path;
use zip::ZipArchive;

const MAX_GLYPHS: usize = 128;
const MAX_JSON: u64 = 8 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Glyph {
    // Безопасный SVG path из координат пикселей; единица — полпикселя Minecraft.
    path: String,
    advance: u32,
}

#[tauri::command]
pub(crate) async fn minecraft_glyphs(
    app: tauri::AppHandle,
    chars: String,
) -> Result<Option<HashMap<char, Glyph>>, String> {
    if chars.len() > MAX_GLYPHS * 4 || chars.chars().count() > MAX_GLYPHS {
        return Err("Слишком много символов шрифта".into());
    }
    let data = crate::paths::data_dir(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let manifest: Option<protocol::Manifest> = File::open(data.join("cached-manifest.json"))
            .ok()
            .and_then(|file| read_json(file, MAX_JSON));
        let version = crate::minecraft::resolve_minecraft_version(manifest.as_ref(), None).ok()?;
        read_glyphs(&data.join("minecraft"), &version, chars.chars().collect())
    })
    .await
    .map_err(|e| e.to_string())
}

fn read_json<T: serde::de::DeserializeOwned>(file: impl Read, limit: u64) -> Option<T> {
    let bytes = read_bytes(file, limit)?;
    serde_json::from_slice(&bytes).ok()
}

fn read_bytes(file: impl Read, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

#[derive(Deserialize)]
struct Bitmap {
    file: String,
    chars: Vec<String>,
    ascent: i32,
    #[serde(default = "default_height")]
    height: u32,
}

fn default_height() -> u32 {
    8
}

fn read_glyphs(
    root: &Path,
    version: &str,
    mut wanted: HashSet<char>,
) -> Option<HashMap<char, Glyph>> {
    let parent = root.join("versions").join(version);
    // Номер версии может содержать точки — with_extension здесь обрежет его.
    let mut jar = ZipArchive::new(File::open(parent.join(format!("{version}.jar"))).ok()?).ok()?;
    let font: serde_json::Value = read_json(
        jar.by_name("assets/minecraft/font/include/default.json")
            .ok()?,
        256 * 1024,
    )?;
    let mut result = HashMap::new();
    if wanted.remove(&' ') {
        result.insert(
            ' ',
            Glyph {
                path: String::new(),
                advance: 8,
            },
        );
    }
    for provider in font["providers"].as_array()? {
        if provider["type"] == "bitmap" {
            if let Ok(bitmap) = Bitmap::deserialize(provider) {
                let _ = read_bitmap(&mut jar, bitmap, &mut wanted, &mut result);
            }
        }
    }
    if !wanted.is_empty() {
        let _ = read_unihex(
            root,
            &parent.join(format!("{version}.json")),
            &mut wanted,
            &mut result,
        );
    }
    Some(result)
}

fn read_bitmap(
    jar: &mut ZipArchive<impl Read + Seek>,
    bitmap: Bitmap,
    wanted: &mut HashSet<char>,
    result: &mut HashMap<char, Glyph>,
) -> Option<()> {
    let rows: Vec<Vec<char>> = bitmap.chars.iter().map(|s| s.chars().collect()).collect();
    let cols = rows.first()?.len() as u32;
    if cols == 0
        || rows.iter().any(|row| row.len() != cols as usize)
        || !rows.iter().flatten().any(|c| wanted.contains(c))
    {
        return None;
    }
    let relative = bitmap.file.strip_prefix("minecraft:")?;
    let bytes = read_bytes(
        jar.by_name(&format!("assets/minecraft/textures/{relative}"))
            .ok()?,
        1024 * 1024,
    )?;
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits {
        bytes: 4 * 1024 * 1024,
    });
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    let (cw, ch) = (w / cols, h / rows.len() as u32);
    if w > 1024
        || h > 1024
        || cw == 0
        || cw > 32
        || ch != bitmap.height
        || ch == 0
        || ch > 32
        || !(-32..=32).contains(&bitmap.ascent)
    {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let samples = info.color_type.samples();
    for (row, chars) in rows.into_iter().enumerate() {
        for (col, c) in chars.into_iter().enumerate() {
            if c == '\0' || !wanted.remove(&c) {
                continue;
            }
            let mut path = String::new();
            let mut width = 0;
            for y in 0..ch {
                for x in 0..cw {
                    let at = (row * ch as usize + y as usize) * info.line_size
                        + (col * cw as usize + x as usize) * samples;
                    if samples % 2 != 0 || pixels[at + samples - 1] > 0 {
                        width = width.max(x + 1);
                        pixel(&mut path, x * 2, (7 - bitmap.ascent + y as i32) * 2, 2);
                    }
                }
            }
            result.insert(
                c,
                Glyph {
                    path,
                    advance: (width + 1) * 2,
                },
            );
        }
    }
    Some(())
}

fn read_unihex(
    root: &Path,
    version_json: &Path,
    wanted: &mut HashSet<char>,
    result: &mut HashMap<char, Glyph>,
) -> Option<()> {
    let version: serde_json::Value = read_json(File::open(version_json).ok()?, MAX_JSON)?;
    let index = version["assetIndex"]["id"].as_str()?;
    if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let assets = root.join("assets");
    let index: serde_json::Value = read_json(
        File::open(assets.join("indexes").join(format!("{index}.json"))).ok()?,
        MAX_JSON,
    )?;
    for name in [
        "minecraft/font/unifont.zip",
        "minecraft/font/unifont_pua.zip",
    ] {
        if wanted.is_empty() {
            break;
        }
        let Some(hash) = index["objects"][name]["hash"]
            .as_str()
            .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let Ok(file) = File::open(assets.join("objects").join(&hash[..2]).join(hash)) else {
            continue;
        };
        let Ok(mut zip) = ZipArchive::new(file) else {
            continue;
        };
        for i in 0..zip.len().min(16) {
            let Ok(entry) = zip.by_index(i) else { continue };
            let limit = 12 * 1024 * 1024;
            if !entry.name().ends_with(".hex") || entry.size() > limit {
                continue;
            }
            let mut reader = BufReader::new(entry.take(limit));
            let mut line = String::new();
            while !wanted.is_empty() {
                line.clear();
                // В валидном unihex не бывает строк длиннее 160 байт.
                let Ok(n) = (&mut reader).take(160).read_line(&mut line) else {
                    break;
                };
                if n == 0 || n == 160 {
                    break;
                }
                let Some((ch, bits)) = line.trim_end().split_once(':') else {
                    continue;
                };
                let Some(c) = u32::from_str_radix(ch, 16).ok().and_then(char::from_u32) else {
                    continue;
                };
                if wanted.contains(&c) {
                    if let Some(glyph) = hex_glyph(bits) {
                        wanted.remove(&c);
                        result.insert(c, glyph);
                    }
                }
            }
        }
    }
    Some(())
}

fn hex_glyph(bits: &str) -> Option<Glyph> {
    let digits = bits.len() / 16;
    if bits.len() != digits * 16 || !matches!(digits, 2 | 4 | 6 | 8) {
        return None;
    }
    let mut rows = [0u32; 16];
    for (y, row) in rows.iter_mut().enumerate() {
        *row = u32::from_str_radix(bits.get(y * digits..(y + 1) * digits)?, 16).ok()?;
    }
    let occupied = rows.iter().fold(0, |acc, row| acc | row);
    if occupied == 0 {
        return Some(Glyph {
            path: String::new(),
            advance: digits as u32 * 4 + 2,
        });
    }
    let advance = 32 - occupied.leading_zeros() - occupied.trailing_zeros() + 2;
    let left = 31 - occupied.leading_zeros();
    let mut path = String::new();
    for (y, row) in rows.into_iter().enumerate() {
        for x in 0..advance - 2 {
            if row & (1 << (left - x)) != 0 {
                pixel(&mut path, x, y as i32, 1);
            }
        }
    }
    Some(Glyph { path, advance })
}

fn pixel(path: &mut String, x: u32, y: i32, side: u32) {
    use std::fmt::Write;
    let _ = write!(path, "M{x} {y}h{side}v{side}h-{side}z");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unihex_crops_empty_columns_and_keeps_half_pixel_advance() {
        let glyph = hex_glyph(&format!("{:0<32}", "28")).unwrap();
        assert_eq!(glyph.path, "M0 0h1v1h-1zM2 0h1v1h-1z");
        assert_eq!(glyph.advance, 5);
        assert!(hex_glyph(&"я".repeat(16)).is_none());
    }

    #[test]
    #[ignore = "требуется путь к установленному Minecraft 26.2"]
    fn reads_installed_font() {
        let root = std::env::var_os("STARDUST_TEST_MINECRAFT").unwrap();
        let glyphs = read_glyphs(Path::new(&root), "26.2", "AЯ🔥⚔♥".chars().collect()).unwrap();
        for c in ['A', 'Я', '🔥', '⚔', '♥'] {
            assert!(!glyphs[&c].path.is_empty(), "{c}");
        }
    }
}
