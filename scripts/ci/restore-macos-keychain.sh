#!/usr/bin/env bash
# Возвращает default-keychain, сохранённый setup-macos-signing.sh (PREV_KEYCHAIN).
# Вызывается пост-шагом macOS-джобы в launcher-release.yml. На GitHub-hosted
# runner'ах это неважно (машина одноразовая), но на self-hosted (falcon-8)
# без возврата все приложения машины оставались с дефолтной связкой,
# указывающей на удалённый temp-файл: «Связка ключей не найдена».
set -euo pipefail

if [ -z "${PREV_KEYCHAIN:-}" ]; then
  echo "PREV_KEYCHAIN не задан — восстановление не требуется."
  exit 0
fi

if [ ! -f "$PREV_KEYCHAIN" ]; then
  echo "::warning::PREV_KEYCHAIN не существует: $PREV_KEYCHAIN — восстанавливаю на login-связку."
  LOGIN_KC="$HOME/Library/Keychains/login.keychain-db"
  [ -f "$LOGIN_KC" ] || LOGIN_KC=$(ls "$HOME/Library/Keychains/"*.keychain-db 2>/dev/null | head -1 || true)
  if [ -n "${LOGIN_KC:-}" ] && [ -f "$LOGIN_KC" ]; then
    security default-keychain -s "$LOGIN_KC"
  fi
  exit 0
fi

security default-keychain -s "$PREV_KEYCHAIN"
echo "==> Default keychain restored: $PREV_KEYCHAIN"
