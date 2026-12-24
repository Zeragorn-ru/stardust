"""Собирает небольшой атлас Minecraft 26.2 из проверенных игровых ассетов.

Запуск: python3 -I generate-minecraft-glyphs.py [--minecraft /путь/к/minecraft]
Без --minecraft загружает закреплённые ассеты Mojang во временные каталоги.
"""

import argparse
import hashlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.request import urlopen
from zipfile import ZipFile

from PIL import Image

VERSION = "26.2"
CLIENT = "2dc72797acbc1b63fc16a11c4ac393605f453754"
UNIFONT = ("ccd5ac4767ce0a9c71d1dd62f2dc25449789b5dd", "d7caa0e3aa5eb656c51817ae4bfbf3c4d72cdaad")
PUBLIC = Path(__file__).resolve().parent / "public"


def asset(path, url, digest, limit):
    if path is None:
        with TemporaryDirectory() as directory, urlopen(url, timeout=60) as response:
            download = Path(directory) / "asset"
            download.write_bytes(response.read(limit + 1))
            data = download.read_bytes()
    else:
        with path.open("rb") as source:
            data = source.read(limit + 1)
    if len(data) > limit or hashlib.sha1(data).hexdigest() != digest:
        raise ValueError(f"Недопустимый размер или SHA-1: {digest}")
    return ZipFile(io.BytesIO(data))


def glyph(points, side, advance):
    return {"path": "".join(f"M{x} {y}h{side}v{side}h-{side}z" for x, y in points), "advance": advance}


def bitmap_glyphs(jar, wanted, result):
    providers = json.loads(jar.read("assets/minecraft/font/include/default.json"))["providers"]
    for provider in providers:
        if provider["type"] != "bitmap":
            continue
        rows = provider["chars"]
        name = provider["file"].removeprefix("minecraft:")
        with Image.open(io.BytesIO(jar.read(f"assets/minecraft/textures/{name}"))) as png:
            alpha = png.convert("RGBA").getchannel("A")
        cw, ch = alpha.width // len(rows[0]), alpha.height // len(rows)
        if ch != provider.get("height", 8):
            continue
        for row, chars in enumerate(rows):
            for col, char in enumerate(chars):
                if char not in wanted:
                    continue
                cell = alpha.crop((col * cw, row * ch, (col + 1) * cw, (row + 1) * ch))
                points = [(x, y) for y in range(ch) for x in range(cw) if cell.getpixel((x, y))]
                width = max((x + 1 for x, _ in points), default=0)
                result[char] = glyph(((x * 2, (7 - provider["ascent"] + y) * 2) for x, y in points), 2, (width + 1) * 2)
                wanted.remove(char)


def hex_glyphs(archive, wanted, result):
    for name in archive.namelist():
        if not name.endswith(".hex"):
            continue
        with archive.open(name) as lines:
            for line in lines:
                code, _, bits = line.strip().partition(b":")
                char = chr(int(code, 16))
                if char not in wanted:
                    continue
                digits = len(bits) // 16
                width = digits * 4
                pixels = [int(bits[i:i + digits], 16) for i in range(0, len(bits), digits)]
                points = [(x, y) for y, row in enumerate(pixels) for x in range(width) if row & (1 << (width - 1 - x))]
                left = min((x for x, _ in points), default=0)
                right = max((x + 1 for x, _ in points), default=width)
                result[char] = glyph(((x - left, y) for x, y in points), 1, right - left + 2)
                wanted.remove(char)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--minecraft", type=Path)
    options = parser.parse_args()
    root = options.minecraft
    catalog = json.loads((PUBLIC / "emoji/manifest.json").read_text(encoding="utf-8"))["emoji"]
    required = set("_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyzЁё" + "".join(map(chr, range(0x410, 0x450))))
    wanted = required | {char for entry in catalog for char in entry["char"]} | set("✦★⭐")
    wanted.discard(" ")
    result = {" ": glyph([], 2, 8)}
    client = root / "versions" / VERSION / f"{VERSION}.jar" if root else None
    with asset(client, f"https://piston-data.mojang.com/v1/objects/{CLIENT}/client.jar", CLIENT, 50 * 1024**2) as jar:
        bitmap_glyphs(jar, wanted, result)
    for digest in UNIFONT:
        key = f"{digest[:2]}/{digest}"
        path = root / "assets/objects" / key if root else None
        with asset(path, f"https://resources.download.minecraft.net/{key}", digest, 3 * 1024**2) as archive:
            hex_glyphs(archive, wanted, result)
    if required & wanted:
        raise ValueError(f"Не хватает глифов ника: {''.join(sorted(required & wanted))}")
    output = PUBLIC / f"minecraft-glyphs-{VERSION}.json"
    output.write_text(json.dumps(result, ensure_ascii=False, sort_keys=True, separators=(",", ":")), encoding="utf-8")
    print(f"Minecraft {VERSION}: {len(result)} глифов, {output.stat().st_size} байт")


if __name__ == "__main__":
    main()
