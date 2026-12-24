# Архитектура

## Обзор

```mermaid
graph TD
    subgraph Игрок
        LAUNCH[Лаунчер Tauri]
        GAME[Minecraft + authlib-injector]
    end

    subgraph "Сервер (Docker Compose)"
        PROXY[reverse-proxy / nginx + TLS]
        AUTH[auth-server / Rust]
        API[admin / Rust]
        WEB[admin-web / React]
        FILES[file-server / nginx]
        MC[mc-server + authlib-injector]
        DB[(PostgreSQL)]
        VOL[(modpack-data volume)]
        WORLD[(world volume)]
    end

    LAUNCH -->|логин/пароль| PROXY --> AUTH
    LAUNCH -->|manifest + файлы| PROXY --> FILES
    LAUNCH -->|запускает| GAME
    GAME -->|joinServer / hasJoined| PROXY
    MC -->|hasJoined| AUTH

    WEB --> PROXY --> API
    API --> DB
    AUTH --> DB
    API -->|пишет моды/конфиги| VOL
    VOL --> FILES
    VOL -->|server+both| MC
    MC --> WORLD
```

## Поток авторизации (Yggdrasil + authlib-injector)

Сервер остаётся в `online-mode=true`. authlib-injector подменяет зашитые
URL Mojang на наш `auth-server` — и на клиенте (через лаунчер), и на сервере
(через `-javaagent`).

```mermaid
sequenceDiagram
    participant L as Лаунчер
    participant A as auth-server
    participant C as Клиент игры
    participant S as MC-сервер

    L->>A: POST /authserver/authenticate (login, password)
    A-->>L: accessToken + selectedProfile (UUID, name)
    L->>C: запуск игры с токеном + javaagent
    C->>S: подключение, отправка профиля
    S->>C: запрос шифрования + serverId
    C->>A: POST /sessionserver/.../join (accessToken, serverId)
    A-->>C: 204 No Content
    C->>S: продолжает подключение
    S->>A: GET /sessionserver/.../hasJoined?username=&serverId=
    A-->>S: 200 + профиль (UUID, текстуры)
    Note over S: игрок впущен
```

## Режим техработ

На дашборде админки (на мобильном — в «Обзоре») включите «Тех-работы»
и сохраните комментарий для игроков. Лаунчер и лендинг показывают его вместо онлайна. На выделенном
сервере мод Stardust для NeoForge или Fabric проверяет режим через
`auth-server` с тем же `STARDUST_SERVER_TOKEN`, что и для телеметрии.
Без настроенного токена мод не применяет режим. Если токен настроен, после
старта новые входы закрыты до первого успешного ответа API. Дальше временные
ошибки не сбрасывают последний подтверждённый режим; при техработах исключение
для администраторов действует до минуты с последнего успешного ответа.

Во время техработ сервер отключает обычных игроков и отклоняет новые входы
с тем же комментарием. Допускаются только аккаунты с ролью администратора
Stardust по подтверждённому UUID (`online-mode=true`); это не отменяет бан,
whitelist или другие серверные ограничения. Одиночная игра не меняется.

Порядок выпуска: сначала бэкенд, админка и сайт, затем новый JAR на игровой
сервер с перезапуском. Перед включением режима проверьте, что мод получает
состояние с настроенным токеном. Для отображения в лаунчере нужен отдельный
релиз лаунчера; ограничения на сервере действуют независимо от версии клиента.

На тестовом сервере проверьте оба сценария: обычный игрок, который уже в игре,
получает сообщение и не может войти повторно; администратор остаётся в игре
и может переподключиться. Затем выключите режим и проверьте, что обычный вход
и отображение онлайна восстановились.

## Модель сборки (modpack)

Каждый файл сборки имеет:

- `path` — путь относительно `.minecraft` (напр. `mods/sodium.jar`)
- `side` — `client` | `server` | `both`
- `kind` — `mod` | `config` | `resource` | `other`
- `sha1`, `size`
- `overwrite` — затирать ли локальную версию (для конфигов часто `false`)

**Клиентский манифест** содержит файлы со `side ∈ {client, both}`.
**Серверная папка** — файлы со `side ∈ {server, both}`.

Формат манифеста определён в общем crate `crates/protocol`.

### Поиск и установка модов из админки

Админка умеет искать моды на Modrinth и CurseForge и класть их в сборку без
скачивания в браузер:

1. `GET /api/mods/search` — прокси поиска (Modrinth без ключа, CurseForge по
   ключу из настроек). Фильтры — MC-версия и загрузчик сборки.
2. `GET /api/mods/versions` / `GET /api/mods/resolve` — версии проекта и
   лучшая подходящая (для автоустановки зависимостей).
3. `POST /api/builds/:id/install-mods` — сервер сам скачивает JAR по URL,
   считает SHA-1, кладёт в контент-адресное хранилище и регистрирует файл в
   сборке. Хосты CDN ограничены allowlist-ом (SSRF-защита), размер — 256 МБ.

## Процесс обновления (лаунчер)

```mermaid
graph TD
    A[Скачать manifest.json] --> B{Для каждого файла}
    B --> C{SHA-1 совпадает?}
    C -->|да| B
    C -->|нет| D[Скачать файл]
    D --> E[Проверить SHA-1]
    E --> B
    B -->|конец| F[Удалить лишние моды<br/>не из манифеста]
    F --> G[Скачать/проверить JRE]
    G --> H[Собрать команду JVM]
    H --> I[Запустить игру]
```

## Statefulness (Docker volumes)

| Volume          | Содержимое                       | Кто пишет | Кто читает         |
| --------------- | -------------------------------- | --------- | ------------------ |
| `pgdata`        | БД PostgreSQL                    | postgres  | postgres           |
| `modpack-data`  | моды, конфиги, манифест          | admin     | file-server, mc    |
| `world`         | мир Minecraft                    | mc        | mc                 |

Контейнеры эфемерны; всё состояние — в volumes.
