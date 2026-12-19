import type { Badge, Gradient } from "../types";
import McEmoji from "./McEmoji";

interface Props {
  name: string;
  badge?: Pick<Badge, "emoji" | "color" | "bold"> | null;
  gradient?: Pick<Gradient, "colorStart" | "colorEnd" | "bold"> | null;
  className?: string;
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
          <McEmoji
            char={badge.emoji}
            className={"minecraft-nick__badge" + (badge.bold ? " minecraft-nick__badge--bold" : "")}
            style={{ color: badge.color }}
          />
        </span>
      )}
      <span className="minecraft-nick__name-wrap" style={gradient ? { fontWeight: gradient.bold ? 700 : 400 } : undefined}>
        <span className="minecraft-nick__name-shadow" aria-hidden="true">
          {name}
        </span>
        <span className="minecraft-nick__name" style={gradientStyle}>
          {name}
        </span>
      </span>
    </span>
  );
}
