// MobileOverview — мобильный обзор админки.
//
// Собирается из тех же секций, что и десктопный дашборд (dashboard/sections.tsx):
// сервер → тех-работы → события за 24 часа → аккаунты → платформа →
// интеграции. Никаких отдельных «быстрых действий» и «частых сценариев»:
// каждая плитка и строка уже ведёт в свой раздел, поэтому дублирующая
// навигация убрана.

import { useCallback, useMemo } from "react";
import type { ReactNode } from "react";
import { MaintenanceCard } from "../ui/MaintenanceCard";
import { DashboardNavContext } from "../dashboard/nav";
import { useDashboardData } from "../dashboard/useDashboardData";
import { useNow } from "../dashboard/useNow";
import {
  AccountsSection,
  DashboardToolbar,
  EventsSection,
  IntegrationsSection,
  PlatformSection,
  ServerSection,
} from "../dashboard/sections";

type MobileOverviewProps = {
  /** Переход по маршруту админки внутри мобильного шелла. */
  onNavigate: (to: string) => void;
};

export function MobileOverview({ onNavigate }: MobileOverviewProps) {
  const data = useDashboardData();
  const now = useNow();

  const nav = useCallback(
    (to: string, label: ReactNode, className?: string): ReactNode => (
      <button type="button" className={className} onClick={() => onNavigate(to)}>
        {label}
      </button>
    ),
    [onNavigate],
  );

  const shared = useMemo(() => ({ data, now, mobile: true }), [data, now]);

  return (
    <DashboardNavContext.Provider value={nav}>
      <div className="m-screen m-overview">
        <DashboardToolbar data={data} mobile />
        <ServerSection {...shared} />
        <MaintenanceCard />
        <EventsSection {...shared} />
        <AccountsSection {...shared} />
        <PlatformSection {...shared} />
        <IntegrationsSection {...shared} />
      </div>
    </DashboardNavContext.Provider>
  );
}
