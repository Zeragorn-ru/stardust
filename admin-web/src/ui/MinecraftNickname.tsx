import { useEffect, useState, type ReactNode } from "react";
import McEmoji from "../emoji/McEmoji";
import { normalizeMinecraftText } from "../minecraftText";
import type { Badge, Gradient } from "../types";
import { McText } from "./McText";

type Glyph = { path: string; advance: number };
type Atlas = Record<string, Glyph>;
type Colors = [number, number, number];
type NickGradient = Pick<Gradient, "colorStart" | "colorEnd">;
type NickBadge = Pick<Badge, "emoji" | "color">;

let atlasRequest: Promise<Atlas | null> | undefined;
let atlas: Atlas | null = null;

function loadAtlas() {
  return atlasRequest ??= fetch("/minecraft-glyphs-26.2.json")
    .then((response) => response.ok ? response.json() as Promise<Atlas> : null)
    .then((result) => atlas = result)
    .catch(() => null);
}

function parseColor(value: string): Colors | null {
  const hex = value.trim().slice(1);
  if (!/^#(?:[\da-f]{3}|[\da-f]{6})$/i.test(value.trim())) return null;
  const full = hex.length === 3 ? Array.from(hex, (c) => c + c).join("") : hex;
  return [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16)) as Colors;
}

function PixelRun({ text, from, to = from, fallback }: {
  text: string;
  from: Colors;
  to?: Colors;
  fallback: ReactNode;
}) {
  const [glyphs, setGlyphs] = useState(atlas);
  useEffect(() => {
    let active = true;
    void loadAtlas().then((result) => { if (active) setGlyphs(result); });
    return () => { active = false; };
  }, []);

  const chars = Array.from(normalizeMinecraftText(text));
  if (!glyphs || !chars.length || chars.length > 64 || chars.some((char) => !glyphs[char])) return fallback;
  let width = 0;
  const letters = chars.map((char, i) => {
    const glyph = glyphs[char];
    const x = width;
    width += glyph.advance;
    const t = i / Math.max(chars.length - 1, 1);
    const rgb = from.map((channel, c) => Math.round(channel + (to[c] - channel) * t));
    return { path: glyph.path, x, fill: `rgb(${rgb.join(",")})`, shadow: `rgb(${rgb.map((c) => Math.floor(c / 4)).join(",")})` };
  });
  return (
    <span className="game-nick__clip">
      <svg role="img" aria-label={text} shapeRendering="crispEdges" viewBox={`0 -6 ${width + 2} 26`}
        style={{ width: `${(width + 2) / 16}em`, height: "1.625em" }}>
        <g transform="translate(2 2)" aria-hidden="true">
          {letters.map(({ path, x, shadow }, i) => <path key={i} d={path} transform={`translate(${x})`} fill={shadow} />)}
        </g>
        {letters.map(({ path, x, fill }, i) => <path key={i} d={path} transform={`translate(${x})`} fill={fill} />)}
      </svg>
    </span>
  );
}

const WHITE: Colors = [255, 255, 255];

export function MinecraftBadge({ emoji, color }: NickBadge) {
  return <PixelRun text={emoji} from={parseColor(color) ?? WHITE}
    fallback={<McEmoji char={emoji} style={{ color: parseColor(color) ? color : undefined }} />} />;
}

export function MinecraftNickname({ name, badge, gradient }: { name: string; badge?: NickBadge; gradient?: NickGradient }) {
  const from = gradient && parseColor(gradient.colorStart);
  const to = gradient && parseColor(gradient.colorEnd);
  return (
    <span className="game-nick">
      {badge && <span className="game-nick__badge"><MinecraftBadge {...badge} /></span>}
      <PixelRun text={name} from={from && to ? from : WHITE} to={from && to ? to : WHITE} fallback={(
        <span className="game-nick__fallback" style={from && to && gradient ? {
          backgroundImage: `linear-gradient(90deg, ${gradient.colorStart}, ${gradient.colorEnd})`,
          backgroundClip: "text", color: "transparent",
        } : undefined}><McText text={name} /></span>
      )} />
    </span>
  );
}
