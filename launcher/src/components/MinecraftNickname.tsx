import { useEffect, useState, type ReactNode } from "react";
import type { GameGlyph } from "../api";
import { gameCharacters, gameGlyphRun } from "../gameGlyphs";
import type { Badge, Gradient } from "../types";
import McEmoji from "./McEmoji";

interface Props {
  name: string;
  badge?: Pick<Badge, "emoji" | "color" | "bold"> | null;
  gradient?: Pick<Gradient, "colorStart" | "colorEnd" | "bold"> | null;
  className?: string;
}

function gradientColor(gradient: Props["gradient"], t: number): string {
  if (!gradient) return "currentColor";
  const { colorStart, colorEnd } = gradient;
  if (![colorStart, colorEnd].every((color) => /^#[\da-f]{6}$/i.test(color))) return "currentColor";
  const channels = [1, 3, 5].map((i) => {
    const a = parseInt(colorStart.slice(i, i + 2), 16);
    const b = parseInt(colorEnd.slice(i, i + 2), 16);
    return Math.round(a + (b - a) * t);
  });
  return `rgb(${channels.join(",")})`;
}

function shadowColor(color: string): string {
  const hex = /^#([\da-f]{2})([\da-f]{2})([\da-f]{2})$/i.exec(color);
  const rgb = /^rgb\((\d+),(\d+),(\d+)\)$/.exec(color);
  const channels = hex?.slice(1).map((channel) => parseInt(channel, 16))
    ?? rgb?.slice(1).map(Number);
  // Minecraft затемняет каждый канал до четверти исходной яркости.
  return channels ? `rgb(${channels.map((channel) => Math.floor(channel / 4)).join(",")})` : "#3f3f3f";
}

function PixelRun({ text, color, bold, fallback }: {
  text: string;
  color: (t: number) => string;
  bold?: boolean;
  fallback: ReactNode;
}) {
  const [run, setRun] = useState<{ text: string; glyphs: GameGlyph[] } | null>(null);
  useEffect(() => {
    let active = true;
    const chars = gameCharacters(text);
    if (chars.length && chars.length <= 64) {
      void gameGlyphRun(chars).then((glyphs) => {
        if (active) setRun(glyphs ? { text, glyphs } : null);
      });
    }
    return () => { active = false; };
  }, [text]);

  if (!run || run.text !== text) return fallback;
  const { glyphs } = run;
  // Смещаем копию на один пиксель Minecraft (две единицы SVG).
  const boldOffset = bold ? 2 : 0;
  let width = 0;
  const letters = glyphs.map((glyph, index) => {
    const x = width;
    width += glyph.advance + boldOffset;
    return { path: glyph.path, x, fill: color(index / Math.max(glyphs.length - 1, 1)) };
  });
  return (
    <span className="minecraft-nick__pixels-clip">
      <svg
        className="minecraft-nick__pixels"
        role="img"
        aria-label={text}
        viewBox={`0 -6 ${width + 2} 26`}
        style={{ width: `${(width + 2) / 16}em`, height: "1.625em" }}
        shapeRendering="crispEdges"
      >
        <g transform="translate(2 2)" aria-hidden="true">
          {letters.map(({ path, x, fill }, i) => (
            <g key={i} transform={`translate(${x})`} fill={shadowColor(fill)}>
              <path d={path} />
              {boldOffset > 0 && <path d={path} transform={`translate(${boldOffset})`} />}
            </g>
          ))}
        </g>
        {letters.map(({ path, x, fill }, i) => (
          <g key={i} transform={`translate(${x})`} fill={fill}>
            <path d={path} />
            {boldOffset > 0 && <path d={path} transform={`translate(${boldOffset})`} />}
          </g>
        ))}
      </svg>
    </span>
  );
}

export default function MinecraftNickname({ name, badge, gradient, className }: Props) {
  const gradientStyle = gradient
    ? {
        background: `linear-gradient(90deg, ${gradient.colorStart}, ${gradient.colorEnd})`,
        WebkitBackgroundClip: "text",
        WebkitTextFillColor: "transparent",
      }
    : undefined;

  return (
    <span className={"minecraft-nick" + (className ? ` ${className}` : "")}>
      {badge && (
        <span className="minecraft-nick__badge-wrap">
          <PixelRun text={badge.emoji} bold={badge.bold} color={() => badge.color} fallback={(
            <McEmoji
              char={badge.emoji}
              className={"minecraft-nick__badge" + (badge.bold ? " minecraft-nick__badge--bold" : "")}
              style={{ color: badge.color, fontWeight: badge.bold ? 700 : 400 }}
            />
          )} />
        </span>
      )}
      <PixelRun text={name} bold={gradient?.bold} color={(t) => gradientColor(gradient, t)} fallback={(
        <span className="minecraft-nick__name-wrap" style={gradient ? { fontWeight: gradient.bold ? 700 : 400 } : undefined}>
          <span className="minecraft-nick__name-shadow" aria-hidden="true">{name}</span>
          <span className="minecraft-nick__name" style={gradientStyle}>{name}</span>
        </span>
      )} />
    </span>
  );
}
