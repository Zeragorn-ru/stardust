// Экран «Внешние моды»: allowlist разрешённых хешей и правила блокировки,
// по которым лаунчер удаляет совпавшие JAR-файлы из папки mods до запуска
// игры. Опасные действия — только через useConfirm, результаты действий —
// тостами.
//
// Форма allow (план 3.7): allowlist пополняется не только из модалки
// деталей лога — хеш можно вписать прямо здесь. Валидация
// /^[a-f0-9]{64}$/i — inline, до сабмита; пустое состояние allowlist
// ссылается на /logs?type=external_mods, откуда берутся хеши.

import { useCallback, useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { api, ApiError } from "../api";
import type { ExternalModAllowlistEntry, ExternalModBlockRule, ExternalModFile, ExternalPurgePlayer } from "../types";
import { useConfirm, useToast } from "../ui/feedback";
import { Field, FieldInput, fieldTouchedError } from "../ui/Field";
import { LoadPanel } from "../ui/EmptyState";

// Валидация хеша — та же, что на бэкенде (64 hex-символа).
const SHA_RE = /^[a-f0-9]{64}$/i;

// Подпись вердикта AI-проверки образца — для чипа в списке файлов.
const VERDICT_LABEL: Record<string, string> = {
  forbidden: "Запрещён",
  suspicious: "Подозрителен",
  allowed: "Разрешён",
};

function formatBytes(size: number): string {
  if (size >= 1024 * 1024) return `${(size / (1024 * 1024)).toFixed(1)} МБ`;
  if (size >= 1024) return `${Math.round(size / 1024)} КБ`;
  return `${size} Б`;
}

// Короткое человекочитаемое описание правила — для диалога подтверждения и
// aria-label кнопки удаления. Хеш усекаем, чтобы не тащить 64 символа в подпись.
function describeRule(rule: ExternalModBlockRule): string {
  const parts: string[] = [];
  if (rule.sha256) parts.push(`хеш ${rule.sha256.slice(0, 12)}…`);
  if (rule.nameSubstring) parts.push(`имя содержит «${rule.nameSubstring}»`);
  return parts.join(" или ");
}

export function ExternalModsView({ mobile = false }: { mobile?: boolean }) {
  const toast = useToast();
  const confirm = useConfirm();
  const [allowlist, setAllowlist] = useState<ExternalModAllowlistEntry[]>([]);
  const [rules, setRules] = useState<ExternalModBlockRule[]>([]);
  const [sha256, setSha256] = useState("");
  const [nameSubstring, setNameSubstring] = useState("");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Индивидуальный запрет сторонних файлов: список игроков, у которых
  // лаунчер при запуске удаляет всё чужое. Добавление по нику, удаление —
  // по uuid из списка.
  const [purgePlayers, setPurgePlayers] = useState<ExternalPurgePlayer[]>([]);
  const [purgeUsername, setPurgeUsername] = useState("");
  const [purgeSaving, setPurgeSaving] = useState(false);
  const [purgeBusy, setPurgeBusy] = useState<string | null>(null);

  // Поля формы allow: хеш + подпись (modId/jarName), по которой запись
  // опознают в списке и в отчётах лаунчера.
  const [allowHash, setAllowHash] = useState("");
  const [allowName, setAllowName] = useState("");
  const [allowTouched, setAllowTouched] = useState({ hash: false, name: false });
  const [allowing, setAllowing] = useState(false);

  // Скачанные образцы сторонних файлов: лаунчер прикладывает сами файлы к
  // отчёту, сервер хранит их и проверяет AI. Здесь — список + ручные действия.
  const [files, setFiles] = useState<ExternalModFile[]>([]);
  const [fileBusy, setFileBusy] = useState<string | null>(null);

  const load = useCallback(async () => {
    // Флаг ставим и на повторных вызовах, чтобы «Повторить» давал видимый
    // отклик (спиннер), а не «тихий» фоновый запрос.
    setLoading(true);
    setError(null);
    try {
      const [allowlistResponse, rulesResponse, purgeResponse, filesResponse] = await Promise.all([
        api.listExternalModAllowlist(),
        api.listExternalModBlockRules(),
        api.listExternalPurgePlayers(),
        api.listExternalModFiles(),
      ]);
      setAllowlist(allowlistResponse.entries);
      setRules(rulesResponse.rules);
      setPurgePlayers(purgeResponse.players);
      setFiles(filesResponse.files);
    } catch (reason) {
      // Ошибку загрузки показываем панелью с кнопкой «Повторить» (как в
      // журнале), а не только тостом: без списков экран бесполезен.
      setError(reason instanceof ApiError ? reason.message : "Не удалось загрузить правила модов");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => { void load(); }, [load]);

  async function addRule(event: React.FormEvent) {
    event.preventDefault();
    const hash = sha256.trim().toLowerCase();
    const substring = nameSubstring.trim();
    if (!hash && !substring) return;
    setSaving(true);
    try {
      await api.addExternalModBlockRule({
        ...(hash ? { sha256: hash } : {}),
        ...(substring ? { nameSubstring: substring } : {}),
      });
      setSha256("");
      setNameSubstring("");
      toast.success("Правило блокировки добавлено");
      await load();
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось добавить правило");
    } finally {
      setSaving(false);
    }
  }

  async function addAllow(event: React.FormEvent) {
    event.preventDefault();
    const hash = allowHash.trim().toLowerCase();
    const name = allowName.trim();
    if (!SHA_RE.test(hash) || !name) return;
    setAllowing(true);
    try {
      await api.allowExternalMod({ modId: name, jarName: name, sha256: hash });
      setAllowHash("");
      setAllowName("");
      setAllowTouched({ hash: false, name: false });
      toast.success(`Мод «${name}» разрешён`);
      await load();
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось разрешить мод");
    } finally {
      setAllowing(false);
    }
  }

  async function removeAllowlistEntry(entry: ExternalModAllowlistEntry) {
    const ok = await confirm({
      title: `Убрать разрешение для «${entry.jarName}»?`,
      body: "Файл с диска не удаляется, но при следующем запуске мод снова попадёт в отчёт о сторонних модах.",
      confirmText: "Убрать",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.removeExternalModAllowlist(entry.id);
      setAllowlist((current) => current.filter((item) => item.id !== entry.id));
      toast.success(`Разрешение для ${entry.jarName} удалено`);
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось удалить разрешение");
    }
  }

  async function removeRule(rule: ExternalModBlockRule) {
    const ok = await confirm({
      title: "Удалить правило блокировки?",
      body: `Правило: ${describeRule(rule)}. Совпавшие JAR-файлы больше не будут удаляться из папки mods до запуска игры.`,
      confirmText: "Удалить",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.removeExternalModBlockRule(rule.id);
      setRules((current) => current.filter((item) => item.id !== rule.id));
      toast.success("Правило блокировки удалено");
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось удалить правило");
    }
  }

  async function blockHash(entry: ExternalModAllowlistEntry) {
    const ok = await confirm({
      title: `Заблокировать «${entry.jarName}» по хешу?`,
      body: "JAR-файлы с этим хешем будут удаляться из папки mods у всех игроков до запуска игры. Блокировка имеет приоритет над разрешением.",
      confirmText: "Заблокировать",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.addExternalModBlockRule({ sha256: entry.sha256 });
      toast.success(`Мод ${entry.jarName} заблокирован по хешу`);
      await load();
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось заблокировать мод");
    }
  }

  async function addPurgePlayer(event: React.FormEvent) {
    event.preventDefault();
    const username = purgeUsername.trim();
    if (!username || purgeSaving) return;
    // Опасное действие: у этого игрока при запуске удалятся «лишние» файлы.
    const ok = await confirm({
      title: "Запретить сторонние файлы игроку?",
      body: `При запуске игры лаунчер удалит у ${username} моды вне сборки, ресурспаки и шейдеры, установленные не через лаунчер. Файлы не восстанавливаются.`,
      confirmText: "Запретить",
      danger: true,
    });
    if (!ok) return;
    setPurgeSaving(true);
    try {
      await api.addExternalPurgePlayer({ username });
      setPurgeUsername("");
      const response = await api.listExternalPurgePlayers();
      setPurgePlayers(response.players);
      toast.success(`Игроку ${username} запрещены сторонние файлы`);
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось добавить игрока");
    } finally {
      setPurgeSaving(false);
    }
  }

  async function removePurgePlayer(player: ExternalPurgePlayer) {
    if (purgeBusy) return;
    setPurgeBusy(player.uuid);
    try {
      await api.removeExternalPurgePlayer(player.uuid);
      setPurgePlayers((current) => current.filter((item) => item.uuid !== player.uuid));
      toast.success(`Игроку ${player.username} разрешены сторонние файлы`);
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось убрать игрока");
    } finally {
      setPurgeBusy(null);
    }
  }

  async function recheckFile(file: ExternalModFile) {
    setFileBusy(file.sha256);
    try {
      const verdict = await api.analyzeExternalModFile(file.sha256);
      setFiles((current) =>
        current.map((item) =>
          item.sha256 === file.sha256 ? { ...item, aiStatus: "done", aiVerdict: verdict } : item,
        ),
      );
      toast.success(`Проверка завершена: ${VERDICT_LABEL[verdict.status] ?? verdict.status}`);
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось выполнить проверку");
    } finally {
      setFileBusy(null);
    }
  }

  async function downloadFile(file: ExternalModFile) {
    setFileBusy(file.sha256);
    try {
      await api.downloadExternalModFile(file.sha256);
    } catch (reason) {
      toast.error(reason instanceof ApiError ? reason.message : "Не удалось скачать файл");
    } finally {
      setFileBusy(null);
    }
  }

  const hashError = allowHash.trim() !== "" && !SHA_RE.test(allowHash.trim())
    ? "Хеш — 64 hex-символа (a–f, 0–9)"
    : null;

  return (
    <div className="view external-mods-view">
      <header className="view-head page-head">
        <div>
          <span className="eyebrow">Безопасность клиента</span>
          <h1>Внешние моды</h1>
          <p className="muted">Разрешённые моды и правила удаления до запуска Minecraft.</p>
        </div>
      </header>

      <section className="panel panel-flat external-mods-warning">
        <strong>Правила применяются до запуска игры</strong>
        <span className="muted">Совпавшие JAR-файлы будут удалены из папки mods. Блокировка по хешу имеет приоритет над разрешением.</span>
      </section>

      {/* Индивидуальный запрет сторонних файлов: список игроков, у которых
          лаунчер при запуске удаляет всё чужое. */}
      <section className="panel panel-flat">
        <div className="section-head">
          <div>
            <span className="eyebrow">Очистка сторонних файлов</span>
            <h2>Запрет для отдельных игроков</h2>
          </div>
          <span className="badge">{purgePlayers.length}</span>
        </div>
        <form className="external-mod-rule-form" onSubmit={addPurgePlayer}>
          <label>
            <span>Ник игрока</span>
            <input
              value={purgeUsername}
              onChange={(event) => setPurgeUsername(event.target.value)}
              placeholder="Steve"
              disabled={purgeSaving || loading}
              aria-label="Ник игрока для запрета сторонних файлов"
            />
          </label>
          <button type="submit" disabled={purgeSaving || loading || purgeUsername.trim() === ""}>
            {purgeSaving ? "Добавляем…" : "Запретить"}
          </button>
        </form>
        {loading ? (
          <LoadPanel aria-label="Загрузка списка запрета" />
        ) : purgePlayers.length === 0 ? (
          <div className="external-mod-empty">
            <strong>Запрет никому не назначен</strong>
            <p className="muted">
              Указанным здесь игрокам лаунчер при запуске удалит моды вне сборки и паки, установленные
              не через лаунчер. Уведомления о сторонних файлах приходят админам независимо от этого
              списка.
            </p>
          </div>
        ) : (
          <div className="external-mod-list">
            {purgePlayers.map((player) => (
              <article className="external-mod-row" key={player.uuid}>
                <div className="external-mod-row__main">
                  <strong>{player.username}</strong>
                  <code>{player.uuid}</code>
                </div>
                <div className="external-mod-row__actions">
                  <button
                    className="secondary"
                    type="button"
                    disabled={purgeBusy === player.uuid}
                    aria-label={`Разрешить сторонние файлы игроку ${player.username}`}
                    onClick={() => void removePurgePlayer(player)}
                  >
                    {purgeBusy === player.uuid ? "Убираем…" : "Разрешить"}
                  </button>
                </div>
              </article>
            ))}
          </div>
        )}
      </section>

      <section className="panel panel-flat">
        <div className="section-head">
          <div>
            <span className="eyebrow">Правила блокировки</span>
            <h2>Заблокировать мод</h2>
          </div>
        </div>
        <form className="external-mod-rule-form" onSubmit={addRule}>
          <Field label="SHA-256" inputId="block-sha">
            {(control) => (
              <FieldInput
                control={control}
                value={sha256}
                onChange={(event) => setSha256(event.target.value)}
                placeholder="64 символа хеша"
                inputMode="text"
              />
            )}
          </Field>
          <Field label="Слово в имени JAR" inputId="block-name">
            {(control) => (
              <FieldInput
                control={control}
                value={nameSubstring}
                onChange={(event) => setNameSubstring(event.target.value)}
                placeholder="например, voxy"
              />
            )}
          </Field>
          <button className="primary" type="submit" disabled={saving || (!sha256.trim() && !nameSubstring.trim())}>
            {saving ? "Добавление…" : "Заблокировать"}
          </button>
        </form>
      </section>

      {/* Форма allow (план 3.7): пополняет allowlist прямо с экрана, а не
          только из модалки деталей лога. Хеш валидируется inline. */}
      <section className="panel panel-flat">
        <div className="section-head">
          <div>
            <span className="eyebrow">Разрешить мод</span>
            <h2>Разрешить по SHA-256</h2>
          </div>
        </div>
        <form className="external-mod-rule-form" onSubmit={addAllow}>
          <Field
            label="SHA-256"
            inputId="allow-sha"
            error={fieldTouchedError(allowTouched.hash, hashError)}
          >
            {(control) => (
              <FieldInput
                control={control}
                value={allowHash}
                onChange={(event) => setAllowHash(event.target.value)}
                onBlur={() => setAllowTouched((t) => ({ ...t, hash: true }))}
                placeholder="хеш из отчёта о сторонних модах"
                inputMode="text"
              />
            )}
          </Field>
          <Field label="Имя мода / JAR" inputId="allow-name">
            {(control) => (
              <FieldInput
                control={control}
                value={allowName}
                onChange={(event) => setAllowName(event.target.value)}
                onBlur={() => setAllowTouched((t) => ({ ...t, name: true }))}
                placeholder="например, voxy"
              />
            )}
          </Field>
          <button className="primary" type="submit" disabled={allowing || !SHA_RE.test(allowHash.trim()) || !allowName.trim()}>
            {allowing ? "Добавление…" : "Разрешить"}
          </button>
        </form>
      </section>

      {error ? (
        <section className="panel panel-flat external-mod-empty">
          <strong>{error}</strong>
          <button className="secondary" type="button" onClick={() => void load()}>Повторить</button>
        </section>
      ) : (
        <div className="external-mods-columns">
          <section className="panel panel-flat">
            <div className="section-head">
              <div><span className="eyebrow">Разрешённые</span><h2>Разрешённые моды</h2></div>
              <span className="badge">{allowlist.length}</span>
            </div>
            {loading ? (
              <LoadPanel aria-label="Загрузка разрешённых модов" />
            ) : allowlist.length === 0 ? (
              <div className="external-mod-empty">
                <strong>Разрешённых модов пока нет</strong>
                <p className="muted">
                  {/* На десктопе — SPA-ссылка в роутер; на мобильном (без
                      роутера) — обычный переход на /m/?tab=logs&type=. */}
                  Хеш можно взять из событий{" "}
                  {mobile
                    ? <a href="/m/?tab=logs&type=external_mods">«Сторонние моды» в журнале</a>
                    : <Link to="/events?type=external_mods">«Сторонние моды» в журнале</Link>}{" "}
                  — или вписать его в форму «Разрешить по SHA-256» выше.
                </p>
              </div>
            ) : (
              <div className="external-mod-list">
                {allowlist.map((entry) => (
                  <article className="external-mod-row" key={entry.id}>
                    <div className="external-mod-row__main">
                      <strong>{entry.jarName}</strong>
                      <small>{entry.modId}</small>
                      <code>{entry.sha256}</code>
                    </div>
                    <div className="external-mod-row__actions">
                      {/* aria-label с именем JAR: кнопки в разных строках
                          иначе одинаково звучат для скринридера. */}
                      <button className="secondary" type="button" aria-label={`Заблокировать hash мода ${entry.jarName}`} onClick={() => void blockHash(entry)}>Заблокировать hash</button>
                      <button className="danger" type="button" aria-label={`Убрать разрешение для ${entry.jarName}`} onClick={() => void removeAllowlistEntry(entry)}>Убрать</button>
                    </div>
                  </article>
                ))}
              </div>
            )}
          </section>

          <section className="panel panel-flat">
            <div className="section-head">
              <div><span className="eyebrow">Запреты</span><h2>Правила блокировки</h2></div>
              <span className="badge">{rules.length}</span>
            </div>
            {loading ? (
              <LoadPanel aria-label="Загрузка правил блокировки" />
            ) : rules.length === 0 ? (
              <div className="external-mod-empty">
                <strong>Правил блокировки пока нет</strong>
                <p className="muted">Заполните форму «Заблокировать мод» выше: совпавшие JAR-файлы будут удаляться из папки mods до запуска игры.</p>
              </div>
            ) : (
              <div className="external-mod-list">
                {rules.map((rule) => (
                  <article className="external-mod-row" key={rule.id}>
                    <div className="external-mod-row__main">
                      {rule.sha256 && <code>{rule.sha256}</code>}
                      {rule.nameSubstring && <strong>Имя содержит: {rule.nameSubstring}</strong>}
                    </div>
                    <button className="danger" type="button" aria-label={`Удалить правило: ${describeRule(rule)}`} onClick={() => void removeRule(rule)}>Удалить</button>
                  </article>
                ))}
              </div>
            )}
          </section>
        </div>
      )}

      {/* Скачанные образцы: сами файлы, приложенные лаунчером к отчётам.
          AI-вердикт обновляется фоновым воркером; кнопка «Проверить» —
          ручной перезапуск. */}
      <section className="panel panel-flat">
        <div className="section-head">
          <div>
            <span className="eyebrow">Античит</span>
            <h2>Скачанные образцы</h2>
          </div>
          <span className="badge">{files.length}</span>
        </div>
        {loading ? (
          <LoadPanel aria-label="Загрузка образцов" />
        ) : files.length === 0 ? (
          <div className="external-mod-empty">
            <strong>Образцов пока нет</strong>
            <p className="muted">
              Лаунчер прикладывает сторонние моды и ресурспаки к отчётам — они появятся здесь
              после первого срабатывания.
            </p>
          </div>
        ) : (
          <div className="external-mod-list">
            {files.map((file) => {
              const verdict = file.aiStatus === "done" && file.aiVerdict && "status" in file.aiVerdict
                ? file.aiVerdict
                : null;
              return (
                <article className="external-mod-row" key={file.sha256}>
                  <div className="external-mod-row__main">
                    <strong>{file.filename}</strong>
                    <small>
                      {file.kind === "resourcepack" ? "ресурспак" : file.kind === "shader" ? "шейдерпак" : "мод"}
                      {" · "}
                      {formatBytes(file.sizeBytes)}
                      {file.reportedBy ? ` · игрок ${file.reportedBy}` : ""}
                    </small>
                    <code>{file.sha256}</code>
                    {verdict && (
                      <small className="external-mod-verdict">
                        {verdict.status === "forbidden" ? "🚫" : verdict.status === "suspicious" ? "🟠" : "✅"}{" "}
                        {VERDICT_LABEL[verdict.status]}
                        {/* Категория нарушения из вердикта (xray, combat, …). */}
                        {verdict.category && verdict.category !== "benign" ? ` · ${verdict.category}` : ""}
                        {" — "}
                        {verdict.reason}
                        {verdict.sourceUrl && (
                          <>
                            {" · "}
                            <a href={verdict.sourceUrl} target="_blank" rel="noreferrer">источник</a>
                          </>
                        )}
                      </small>
                    )}
                    {file.sampleAvailable === false ? (
                      <small className="muted">Срок хранения файла истёк.</small>
                    ) : file.aiStatus === "failed" ? (
                      <small className="muted">Проверка не удалась — можно повторить.</small>
                    ) : !file.aiStatus ? (
                      <small className="muted">Ожидает AI-проверки.</small>
                    ) : null}
                  </div>
                  {file.sampleAvailable !== false && (
                    <div className="external-mod-row__actions">
                      {!verdict && (
                        <button
                          className="secondary"
                          type="button"
                          disabled={fileBusy === file.sha256}
                          aria-label={`Проверить AI-ом файл ${file.filename}`}
                          onClick={() => void recheckFile(file)}
                        >
                          {fileBusy === file.sha256 ? "Проверка…" : "Проверить"}
                        </button>
                      )}
                      <button
                        className="secondary"
                        type="button"
                        disabled={fileBusy === file.sha256}
                        aria-label={`Скачать файл ${file.filename}`}
                        onClick={() => void downloadFile(file)}
                      >
                        Скачать
                      </button>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
