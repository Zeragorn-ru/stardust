import { useEffect, useState, type ReactNode } from "react";
import type { GameGlyph } from "../api";
import { gameCharacters, gameGlyphRun } from "../gameGlyphs";
import type { Badge, Gradient } from "../types";
import McEmoji from "./McEmoji";

interface Props {
  name: string;
  badge?: Pick<Badge, "emoji" | "color"> | null;
  gradient?: Pick<Gradient, "colorStart" | "colorEnd"> | null;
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

function PixelRun({ text, color, fallback }: {
  text: string;
  color: (t: number) => string;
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
  let width = 0;
  const letters = glyphs.map((glyph, index) => {
    const x = width;
    width += glyph.advance;
    return <path key={index} d={glyph.path} transform={`translate(${x})`} fill={color(index / Math.max(glyphs.length - 1, 1))} />;
  });
  return (
    <svg
      className="minecraft-nick__pixels"
      role="img"
      aria-label={text}
      viewBox={`0 -6 ${width + 2} 26`}
      style={{ width: `${(width + 2) / 16}em`, height: "1.625em" }}
      shapeRendering="crispEdges"
    >
      <g transform="translate(2 2)" style={{ filter: "brightness(0.25)" }}>{letters}</g>
      <g>{letters}</g>
    </svg>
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
          <PixelRun text={badge.emoji} color={() => badge.color} fallback={(
            <McEmoji char={badge.emoji} className="minecraft-nick__badge" style={{ color: badge.color }} />
          )} />
        </span>
      )}
      <PixelRun text={name} color={(t) => gradientColor(gradient, t)} fallback={(
        <span className="minecraft-nick__name-wrap">
          <span className="minecraft-nick__name-shadow" aria-hidden="true">{name}</span>
          <span className="minecraft-nick__name" style={gradientStyle}>{name}</span>
        </span>
      )} />
    </span>
  );
}
