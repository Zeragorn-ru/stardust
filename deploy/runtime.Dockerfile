# syntax=docker/dockerfile:1
#
# Рантайм-образы серверных сервисов. Компиляция сюда НЕ входит: бинари уже
# собраны в CI-джобе build (один прогон cargo на всё) и передаются как
# артефакты. Контекст сборки — каталог с готовым бинарём нужного сервиса.

# --- Общая база рантайма ---
FROM debian:bookworm-slim AS runtime-base
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl tzdata \
    && rm -rf /var/lib/apt/lists/*

# --- auth-server ---
FROM runtime-base AS auth-server
COPY auth-server /usr/local/bin/auth-server
# Внутри контейнера слушаем все интерфейсы; наружу пробрасываем через compose.
ENV AUTH_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/auth-server"]

# --- admin-server ---
FROM runtime-base AS admin-server
# Продовая БД — PostgreSQL 17. Клиент из Debian bookworm (15) не сможет
# сделать дамп более нового сервера, поэтому ставим клиент 17 из PGDG.
RUN curl -fsSL https://www.postgresql.org/media/keys/ACCC4CF8.asc -o /usr/share/keyrings/pgdg.asc \
    && printf '%s\n' 'deb [signed-by=/usr/share/keyrings/pgdg.asc] https://apt.postgresql.org/pub/repos/apt bookworm-pgdg main' > /etc/apt/sources.list.d/pgdg.list \
    && apt-get update \
    && apt-get install -y --no-install-recommends postgresql-client-17 \
    && rm -rf /var/lib/apt/lists/*
COPY admin-server /usr/local/bin/admin-server
ENV ADMIN_BIND=0.0.0.0:8081
# Каталог с байтами файлов сборок (монтируется volume через compose).
ENV MODPACK_DIR=/data/modpack
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/admin-server"]

# --- telegram-bot ---
# Тонкий сервис: только DATABASE_URL из окружения, токен берётся из БД.
# Портов и volume не требует, наружу ничего не публикует.
FROM runtime-base AS telegram-bot
COPY telegram-bot /usr/local/bin/telegram-bot
ENTRYPOINT ["/usr/local/bin/telegram-bot"]