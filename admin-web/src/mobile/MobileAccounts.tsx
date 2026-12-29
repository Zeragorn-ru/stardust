// Аккаунты (мобильный): переиспользуем десктопный экран — он уже размечен с
// data-label на ячейках, а mobile.css превращает таблицу в карточки.
// Заголовок экрана рисует мобильный шелл — здесь только содержимое.

import { AccountsView } from "../views/AccountsView";

export function MobileAccounts() {
  return (
    <div className="m-screen m-screen-reuse">
      <AccountsView mobile />
    </div>
  );
}
