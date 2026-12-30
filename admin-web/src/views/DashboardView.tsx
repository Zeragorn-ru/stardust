// DashboardView — десктопный дашборд админки.
//
// Состав и порядок секций — от «здоровья» к справочнику:
//   1. Сервер — онлайн, TPS, MSPT, график за 24 ч (главный ответ «всё ли живо»).
//   2. Тех-работы — управляющий элемент, который администратор трогает чаще всего.
//   3. События за 24 часа — счётчики и последние инциденты.
//   4. Аккаунты — сводка базы игроков.
//   5. Каналы апдейтера — текущие теги beta и stable.
//   6. Интеграции и сервисы — состояние бэкапов, Telegram, SFTP, AI.
//
// Сами секции живут в dashboard/sections.tsx и общие с мобильным обзором:
// один источник фактов, одни подписи, одни вычисления. Дублирования с
// разделами /builds, /releases, /events, /settings нет — дашборд показывает
// только сводку и ссылается на раздел за подробностями.

import { Link } from "react-router-dom";
import { useMemo } from "react";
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
import type { ReactNode } from "react";

function RouterLink(to: string, label: ReactNode, className?: string): ReactNode {
  return (
    <Link className={className} to={to}>
      {label}
    </Link>
  );
}

export function DashboardView() {
  const data = useDashboardData();
  const now = useNow();

  // Ссылки дашборда — react-router Link, чтобы переход не перезагружал SPA.
  const nav = useMemo(() => RouterLink, []);

  return (
    <DashboardNavContext.Provider value={nav}>
      <div className="kit-dashboard">
        <DashboardToolbar data={data} />
        <ServerSection data={data} now={now} />
        <MaintenanceCard />
        <div className="dash-grid-main">
          <div className="dash-grid-primary">
            <EventsSection data={data} now={now} />
            <AccountsSection data={data} now={now} />
          </div>
          <div className="dash-grid-side">
            <PlatformSection data={data} now={now} />
            <IntegrationsSection data={data} now={now} />
          </div>
        </div>
      </div>
    </DashboardNavContext.Provider>
  );
}
