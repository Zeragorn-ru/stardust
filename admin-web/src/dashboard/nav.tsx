// Ссылки дашборда абстрагированы от шелла: десктоп навигирует через
// react-router (Link), мобильный шелл — состоянием вкладок (onNavigate).
// Секции дашборда не знают, в каком шелле их отрисовали.

import { createContext, useContext } from "react";
import type { ReactNode } from "react";

/** Отрисовать ссылку на маршрут админки. */
export type DashboardLinkRenderer = (
  to: string,
  label: ReactNode,
  className?: string,
) => ReactNode;

function fallbackLink(to: string, label: ReactNode, className?: string): ReactNode {
  return (
    <a className={className} href={to}>
      {label}
    </a>
  );
}

export const DashboardNavContext = createContext<DashboardLinkRenderer>(fallbackLink);

export function useDashboardLink(): DashboardLinkRenderer {
  return useContext(DashboardNavContext);
}
