// Границы ошибок: падение компонента раздела не должно превращать всю
// админку в белый экран. Стек уходит в консоль, пользователь видит причину
// и кнопку «Перезагрузить» — жёсткая перезагрузка очищает сломанное
// состояние React. Ставится на оба входа (десктоп и мобильный) в main.tsx.

import { Component, type ErrorInfo, type ReactNode } from "react";
import { ErrorPanel } from "./EmptyState";

interface Props {
  children: ReactNode;
}

interface State {
  error: Error | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error("Админка упала на интерфейсе:", error, info.componentStack);
  }

  render(): ReactNode {
    if (!this.state.error) return this.props.children;
    return (
      <div className="view pad">
        <ErrorPanel title="Сбой интерфейса" onRetry={() => window.location.reload()}>
          {this.state.error.message}
        </ErrorPanel>
      </div>
    );
  }
}