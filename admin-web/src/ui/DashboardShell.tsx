// DashboardShell — единая оболочка админки (admin-v2, этап 2).
//
// С этого этапа сайдбар общий для ВСЕХ экранов: маршрут «*» в main.tsx
// рендерит шелл, внутри которого DesktopAppContent рисует содержимое
// раздела. Старый сайдбар/топбар DesktopApp убран; авторизация (сессия,
// Login, logout) живёт здесь в одном экземпляре.
//
// Сайдбар 220px, первый пункт — «Дашборд». Имена/иконки остальных пунктов
// берутся из ui/navConfig, чтобы не плодить четвёртую копию навигации.
// «Журнал» (/events) — новый экран admin-v2, в общую NAV-таблицу не добавлен:
// она разделяется с мобильным drawer, у которого этого экрана нет.
//
// Заголовок и подпись шелла вычисляются по текущему URL из той же NAV
// (включая подмаршруты редакторов через subrouteTitle).

import { NavLink, useLocation } from "react-router-dom";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { switchViewHref } from "../app/viewMode";
import { AuthProvider, useAuth } from "../app/useAuth";
import { Login } from "../Login";
import { NAV, NAV_GROUPS, navItem, subrouteTitle } from "./navConfig";
import { IconChart, IconChevronRight, IconLogout, IconSmartphone, IconTerminal } from "./icons";
import { McText } from "./McText";

export function DashboardShell({ children }: { children: ReactNode }) {
  return (
    <AuthProvider>
      <Gate>{children}</Gate>
    </AuthProvider>
  );
}

function Gate({ children }: { children: ReactNode }) {
  const { authed, onLoggedIn } = useAuth();

  if (authed === null) {
    return (
      <div className="kit-shell">
        <div className="login-wrap muted">
          <span className="spinner" />
          Проверка сессии…
        </div>
      </div>
    );
  }

  if (!authed) return <Login onLoggedIn={onLoggedIn} />;

  return <Shell>{children}</Shell>;
}

function Shell({ children }: { children: ReactNode }) {
  const { username, logout } = useAuth();
  const location = useLocation();
  const meta = shellHeading(location.pathname);
  const [, section, id] = location.pathname.split("/");
  const mobileTab = section === "events" ? "logs" : navItem(section).tab;
  const [menuOpen, setMenuOpen] = useState(false);
  const menuButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    setMenuOpen(false);
    document.title = `${meta.title} — StarDust`;
  }, [location.key, meta.title]);

  return (
    <div className="kit-shell">
      <div className="kit-shell-body">
        <aside className="kit-sidebar" onKeyDown={(event) => {
          if (menuOpen && event.key === "Escape") {
            setMenuOpen(false);
            menuButton.current?.focus();
          }
        }}>
          <div className="kit-brand">
            <img src="/stardust-logo.svg?v=palette-lunar" alt="" />
            <strong>StarDust</strong>
            <button type="button" className="kit-menu-toggle" ref={menuButton}
              aria-expanded={menuOpen} aria-controls="desktop-menu"
              onClick={() => setMenuOpen(!menuOpen)}>
              Меню <IconChevronRight size={16} />
            </button>
          </div>
          <div id="desktop-menu" className={`kit-menu${menuOpen ? " open" : ""}`}>
          <nav className="kit-nav" aria-label="Навигация админки">
            <NavLink to="/dashboard" className={({ isActive }) => `kit-nav-item${isActive ? " active" : ""}`}>
              <IconChart size={16} /> Дашборд
            </NavLink>
            {NAV_GROUPS.map((group) => {
              const items = groupItems(group);
              if (items.length === 0) return null;
              return (
                <section key={group} aria-label={group}>
                  <span className="kit-nav-group">{group}</span>
                  {items.map((item) => (
                    <NavLink
                      key={item.route}
                      to={item.route}
                      className={({ isActive }) => `kit-nav-item${isActive ? " active" : ""}`}
                    >
                      {item.icon(16)} <span className="nav-label">{item.label}</span>
                    </NavLink>
                  ))}
                </section>
              );
            })}
          </nav>
          <div className="kit-sidebar-foot">
            <a className="kit-nav-item" href={switchViewHref("mobile", mobileTab, Number(id))}>
              <IconSmartphone size={16} /> Мобильная версия
            </a>
            <div className="kit-user">
              {username && <McText text={username} />}
              <button type="button" className="kit-nav-item" onClick={logout}>
                <IconLogout size={16} /> Выйти
              </button>
            </div>
          </div>
          </div>
        </aside>
        <main className="kit-shell-main">
          <h1 className="kit-shell-title">{meta.title}</h1>
          {meta.subtitle && <p className="kit-shell-subtitle">{meta.subtitle}</p>}
          {children}
        </main>
      </div>
    </div>
  );
}

/**
 * Пункты сайдбара группы: элементы NAV этой группы плюс служебные
 * admin-v2-экраны. «Журнал» (/events) встаёт в «Мониторинг».
 *
 * Старые вкладки в сайдбар не попадают: «Обзор» заменён дашбордом,
 * «Логи» — объединены с «Журналом». Из NAV их не удаляем — таблица
 * разделяется с мобильным приложением, где обе вкладки живы.
 */
const HIDDEN_TABS = new Set(["overview", "logs"]);

function groupItems(group: string): { route: string; label: string; icon: (size: number) => ReactNode }[] {
  const items = NAV.filter((item) => item.group === group && !HIDDEN_TABS.has(item.tab)).map((item) => ({
    route: item.route,
    label: item.label,
    icon: item.icon,
  }));
  if (group === "Мониторинг") {
    items.push({ route: "/events", label: "Журнал", icon: (size) => <IconTerminal size={size} /> });
  }
  return items;
}

/**
 * Заголовок и подпись шелла по текущему маршруту.
 *
 * Канонические имена — из NAV; для подмаршрутов (/builds/:id, /news/:id|new,
 * /guides/:id|new) заголовок подставляет subrouteTitle. Дашборд и журнал —
 * собственные подписи: их нет в NAV, которую разделяет мобильный шелл.
 */
function shellHeading(pathname: string): { title: string; subtitle?: string } {
  if (pathname === "/" || pathname.startsWith("/dashboard")) {
    return {
      title: "Дашборд",
      subtitle: "Состояние сервера, игроков, сборок и инфраструктуры на одном экране.",
    };
  }
  if (pathname.startsWith("/events")) {
    return {
      title: "Журнал",
      subtitle: "Единый журнал событий сервера: входы, выходы, чужие моды и краши.",
    };
  }
  const section = pathname.split("/")[1] || "overview";
  const item = navItem(section);
  const sub = subrouteTitle(pathname);
  return {
    title: sub ?? (item.tab === "overview" ? "Панель управления" : item.label),
    subtitle: item.description,
  };
}
