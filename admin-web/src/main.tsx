import React from "react";
import ReactDOM from "react-dom/client";
import { createBrowserRouter, RouterProvider } from "react-router-dom";
import { DesktopAppContent } from "./desktop/DesktopApp";
import { DashboardShell } from "./ui/DashboardShell";
import { ErrorBoundary } from "./ui/ErrorBoundary";
import { redirectIfWrongView } from "./app/viewMode";
import { reloadOnStaleChunk } from "./app/staleChunks";
import "./styles.css";

// Деплой сменил чанки под открытой вкладкой — тихо перезагружаемся
// вместо красного экрана «error loading dynamically imported module».
reloadOnStaleChunk();

// Телефон на десктопном URL — уводим на /m. Если редиректим, рендерить не нужно.
//
// Data-роутер (а не BrowserRouter) нужен для useBlocker: dirty-guard
// маршрутов-редакторов (/news/:id, /guides/:id) перехватывает SPA-навигацию
// и жёсткую перезагрузку, чтобы черновик не исчезал молча. Дерево маршрутов
// живёт в DesktopAppContent (Routes), шелл — один на все экраны.
//
// admin-v2 (этап 2): сайдбар DashboardShell теперь общий для всех маршрутов,
// содержимое разделов рендерит DesktopAppContent. «/» уводит на /dashboard.
const router = createBrowserRouter([
  {
    path: "*",
    element: (
      <DashboardShell>
        <DesktopAppContent />
      </DashboardShell>
    ),
  },
]);

if (!redirectIfWrongView("desktop")) {
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      {/* Падение раздела — не белый экран на всю админку. */}
      <ErrorBoundary>
        <RouterProvider router={router} />
      </ErrorBoundary>
    </React.StrictMode>,
  );
}
