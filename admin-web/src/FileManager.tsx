// Файловый менеджер сборки (admin-v2, этап 4).
//
// Сервер хранит файлы плоским списком с полным путём относительно `.minecraft`
// (напр. `config/foo/bar.toml`). Дерево каталогов строится на лету из этих
// путей и показывается раскрываемыми нодами: видно всю сборку целиком,
// поиск/фильтры работают поверх плоского списка. Выбор целевой папки при
// загрузке — в FileUpload (дерево + создание папки), а дроп файлов прямо
// на строку папки в дереве кладёт их в неё независимо от общей цели.

import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { api, ApiError } from "./api";
import type { BuildFile, BuildHeader, ModProfile } from "./types";
import { FileUpload, type FileUploadHandle } from "./FileUpload";
import { ModSearch } from "./ModSearch";
import { FileEditor, isEditable } from "./FileEditor";
import {
  baseName,
  formatSize,
  normalizeDir,
  parentDir,
  shortSha,
  slugifyModId,
} from "./format";
import { useConfirm, useToast } from "./ui/feedback";
import { McText } from "./ui/McText";
import { useContextMenu } from "./ui/ContextMenu";
import { useBodyScrollLock } from "./ui/useBodyScrollLock";
import { useDialogFocus } from "./ui/useDialogFocus";
import { useDirtyGuard } from "./ui/useDirtyGuard";
import { Field } from "./ui/Field";
import { SidePicker, type ModSide } from "./ui/kit";
import {
  IconChevronRight,
  IconClose,
  IconCopy,
  IconDownload,
  IconFile,
  IconFilter,
  IconFolder,
  IconLayers,
  IconPencil,
  IconPlus,
  IconPuzzle,
  IconSearch,
  IconSettings,
  IconSort,
  IconMove,
  IconEye,
  IconTrash,
  IconCheck,
} from "./ui/icons";

import "./FileManager.css";
import { KINDS, guessKind } from "./fileUtils";
import {
  buildTree,
  collectFolderPaths,
  collectTreeIds,
  sortFiles,
  validateMinecraftPath,
  type FileSortKey,
  type FolderEntry,
  type SortDirection,
  type TreeNode,
} from "./fileManagerUtils";

const KIND_LABELS: Record<string, string> = {
  mod: "мод",
  config: "конфиг",
  resource: "ресурсы",
  other: "другое",
};

function sideLabel(s: string): string {
  return s === "both" ? "обе" : s === "client" ? "клиент" : "сервер";
}

/** Перевод типа файла в русский язык (для отображения в UI). */
function kindLabel(k: string): string {
  return KIND_LABELS[k] ?? k;
}

/** Русская плюрализация: 1 мод / 2-4 мода / 5+ модов, включая 21 мод. */
function pluralRu(n: number, one: string, few: string, many: string): string {
  if (n % 100 >= 11 && n % 100 <= 14) return many;
  if (n % 10 === 1) return one;
  if (n % 10 >= 2 && n % 10 <= 4) return few;
  return many;
}

function fileCount(n: number) {
  return `${n} ${pluralRu(n, "файл", "файла", "файлов")}`;
}

// Сдвигаем строку целиком, не меняя внутренние поля у чекбокса.
function treeIndent(depth: number) {
  return { marginInlineStart: `min(${depth} * var(--fm-indent), var(--fm-indent-limit))` };
}

const KIND_FILTERS = ["mod", "config", "resource", "other"] as const;

// Не создаём виртуализированный скролл-контейнер: строки имеют разную высоту
// (особенно на мобильных), а selection/shift-selection должны продолжать
// работать по полному массиву. Вместо этого большие списки раскрываются
// порциями, сохраняя обычный DOM и клавиатурную навигацию браузера.
const PROGRESSIVE_BATCH = 200;

function useProgressiveLimit(itemCount: number, resetKey: string): [number, () => void] {
  const [limit, setLimit] = useState(() => Math.min(itemCount, PROGRESSIVE_BATCH));

  useEffect(() => {
    setLimit(Math.min(itemCount, PROGRESSIVE_BATCH));
  }, [itemCount, resetKey]);

  function showMore() {
    setLimit((current) => Math.min(itemCount, current + PROGRESSIVE_BATCH));
  }

  return [limit, showMore];
}

function ProgressiveMore({
  shown,
  total,
  onShowMore,
}: {
  shown: number;
  total: number;
  onShowMore: () => void;
}) {
  if (shown >= total) return null;
  return (
    <div className="fm-progressive-more">
      <button type="button" className="secondary" onClick={onShowMore}>
        Показать ещё ({total - shown})
      </button>
      <span className="muted" aria-live="polite">
        Показано {shown} из {total}
      </span>
    </div>
  );
}

interface FileFilters {
  kind: string;
  side: string;
  optional: "all" | "yes" | "no";
  disabled: "all" | "yes" | "no";
  enabledByDefault: "all" | "yes" | "no";
  overwrite: "all" | "yes" | "no";
  /** Фильтр по профилю модов: "all" | ключ | "none" (общие). */
  profile: string;
}

const EMPTY_FILTERS: FileFilters = {
  kind: "all",
  side: "all",
  optional: "all",
  disabled: "all",
  enabledByDefault: "all",
  overwrite: "all",
  profile: "all",
};

function hasActiveFilters(f: FileFilters): boolean {
  return Object.values(f).some((v) => v !== "all");
}

function publicUrl(path: string): string {
  return new URL(path, window.location.origin).toString();
}

function useDebouncedValue<T>(value: T, delayMs: number): T {
  const [debounced, setDebounced] = useState(value);

  useEffect(() => {
    const timer = window.setTimeout(() => setDebounced(value), delayMs);
    return () => window.clearTimeout(timer);
  }, [value, delayMs]);

  return debounced;
}

export function FileManager({
  buildId,
  build,
  files,
  modProfiles,
  onChanged,
}: {
  buildId: number;
  /** Заголовок сборки: поиск модов фильтрует по MC-версии и загрузчику. */
  build: BuildHeader;
  files: BuildFile[];
  modProfiles: ModProfile[];
  onChanged: () => void;
}) {
  const toast = useToast();
  const confirm = useConfirm();
  const menu = useContextMenu();
  // Диалог управления профилями модов сборки.
  const [profilesOpen, setProfilesOpen] = useState(false);
  // Поиск и установка модов из Modrinth/CurseForge.
  const [modSearchOpen, setModSearchOpen] = useState(false);
  // Свёрнутые папки дерева (по пути); по умолчанию дерево раскрыто целиком.
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [sortKey, setSortKey] = useState<FileSortKey>("path");
  const [sortDirection, setSortDirection] = useState<SortDirection>("asc");
  const [renaming, setRenaming] = useState<BuildFile | null>(null);
  const [renamingFolder, setRenamingFolder] = useState<FolderEntry | null>(null);
  const [moving, setMoving] = useState<BuildFile[] | null>(null);
  const [preview, setPreview] = useState<BuildFile | null>(null);
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<FileFilters>(EMPTY_FILTERS);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [editing, setEditing] = useState<BuildFile | null>(null);
  // Файл, чьи свойства открыты в выезжающей панели справа.
  const [editingProps, setEditingProps] = useState<BuildFile | null>(null);
  const [bulkBusy, setBulkBusy] = useState(false);
  // Прогресс массовой операции: «N из M» для BulkBar.
  const [bulkProgress, setBulkProgress] = useState<{
    done: number;
    total: number;
  } | null>(null);
  // Частичный сбой массовой операции: выделение сводится к неудавшимся,
  // рядом со списком путей и серверных сообщений — кнопка «Повторить».
  const [bulkFailures, setBulkFailures] = useState<
    { file: BuildFile; error: string }[] | null
  >(null);
  // Последняя массовая операция — для повтора неудавшихся строк.
  const lastBulkAction = useRef<((f: BuildFile) => Promise<void>) | null>(null);
  // Активный диалог создания: папка или файл.
  const [creating, setCreating] = useState<"folder" | "file" | null>(null);
  // Папка, чей архив сейчас готовится на сервере (для подписи «Готовлю архив…»).
  const [archivingFolder, setArchivingFolder] = useState<string | null>(null);
  // Перетаскивание файлов на весь менеджер (а не только в зону загрузки).
  const uploadRef = useRef<FileUploadHandle>(null);
  const [dragDepth, setDragDepth] = useState(0);
  // Папка под курсором при перетаскивании: дроп на её строку кладёт файлы
  // прямо в неё (а не в общую «Папку назначения» загрузчика).
  const [dragOverDir, setDragOverDir] = useState<string | null>(null);

  // Драг покинул менеджер (или дроп случился вне папки) — гасим подсветку.
  useEffect(() => {
    if (dragDepth === 0) setDragOverDir((cur) => (cur === null ? cur : null));
  }, [dragDepth]);

  // На ПК файлы можно бросать в любое место менеджера, не только в дропзону.
  function hasFiles(e: React.DragEvent): boolean {
    return Array.from(e.dataTransfer.types).includes("Files");
  }

  function onManagerDragEnter(e: React.DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    setDragDepth((d) => d + 1);
  }

  function onManagerDragOver(e: React.DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
  }

  function onManagerDragLeave(e: React.DragEvent) {
    if (!hasFiles(e)) return;
    setDragDepth((d) => Math.max(0, d - 1));
  }

  function onManagerDrop(e: React.DragEvent) {
    if (!hasFiles(e)) return;
    e.preventDefault();
    setDragDepth(0);
    uploadRef.current?.addFromDataTransfer(e.dataTransfer);
    // Очередь ниже списка — без прокрутки дроп выглядит «пропавшим».
    window.setTimeout(() => uploadRef.current?.scrollIntoQueue(), 150);
  }

  async function copyPublicLink(path: string, label: string) {
    try {
      await navigator.clipboard.writeText(publicUrl(path));
      toast.success(`${label} скопировано`);
    } catch {
      toast.error(`Не удалось скопировать ${label.toLowerCase()}`);
    }
  }

  const activeFilters = hasActiveFilters(filters);
  const debouncedQuery = useDebouncedValue(query, 180);
  const searching = query.trim().length > 0 || activeFilters;
  const searchQuery = debouncedQuery.trim().toLowerCase();

  const tree = useMemo(() => buildTree(files), [files]);

  // Счётчики сборки: всего файлов, модов, опциональных, отключённых, размер.
  const counts = useMemo(
    () => ({
      total: files.length,
      mods: files.filter((f) => f.kind === "mod").length,
      optional: files.filter((f) => f.optional).length,
      disabled: files.filter((f) => f.disabled).length,
      size: files.reduce((s, f) => s + f.sizeBytes, 0),
    }),
    [files],
  );

  /** Свернуть/развернуть папку дерева. */
  function toggleFolder(path: string) {
    setCollapsed((cur) => {
      const next = new Set(cur);
      if (next.has(path)) next.delete(path);
      else next.add(path);
      return next;
    });
  }

  /**
   * Выделение содержимого папки: чекбокс на строке папки выделяет/снимает
   * всё поддерево, после чего работают обычные массовые операции BulkBar
   * (сторона, перезапись, опциональность, отключение, удаление, профили).
   */
  function selectFolder(node: TreeNode, select: boolean) {
    const ids = collectTreeIds(node);
    if (ids.length === 0) return;
    setSelected((cur) => {
      const next = new Set(cur);
      for (const id of ids) {
        if (select) next.add(id);
        else next.delete(id);
      }
      return next;
    });
    setBulkFailures(null);
  }

  /** Состояние чекбокса папки: всё выбрано / выбрана часть / ничего. */
  function folderSelectionState(node: TreeNode): "all" | "some" | "none" {
    let found = 0;
    for (const id of collectTreeIds(node)) if (selected.has(id)) found += 1;
    if (found === 0) return "none";
    return found === node.fileCount ? "all" : "some";
  }

  /** Раскрыть цепочку папок до `dir` (после поиска «Открыть папку файла»). */
  function revealDir(dir: string) {
    const parts = normalizeDir(dir).split("/").filter(Boolean);
    setCollapsed((cur) => {
      const next = new Set(cur);
      for (let i = 1; i <= parts.length; i++) next.delete(parts.slice(0, i).join("/"));
      return next.size === cur.size ? cur : next;
    });
  }

  /** Клик по бейджу профиля: включает фильтр (повторный клик — снимает). */
  function filterByProfile(key: string) {
    setFilters((f) => ({ ...f, profile: f.profile === key ? "all" : key }));
    setFiltersOpen(true);
  }

  // Escape вне диалогов снимает выделение файлов (как в проводниках).
  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key !== "Escape") return;
      // Открытый оверлей обрабатывает Escape сам — не мешаем.
      if (document.querySelector(".modal-backdrop, .fm-drawer-backdrop")) return;
      setSelected((cur) => (cur.size ? new Set() : cur));
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Смена поиска/фильтров, как и смена папки (см. navigateDir), обнуляет
  // выделение: невидимые строки не должны попадать под BulkBar-патчи.
  useEffect(() => {
    setSelected(new Set());
    setBulkFailures(null);
    anchorIdx.current = null;
  }, [query, filters]);

  // При активных фильтрах/поиске показываем плоский список совпадений по всем папкам.
  const searchResults = useMemo(() => {
    if (!searching) return [];
    const q = searchQuery;
    return sortFiles(files
      .filter((f) => {
        if (filters.kind !== "all" && f.kind !== filters.kind) return false;
        if (filters.side !== "all" && f.side !== filters.side) return false;
        if (filters.optional === "yes" && !f.optional) return false;
        if (filters.optional === "no" && f.optional) return false;
        if (filters.disabled === "yes" && !f.disabled) return false;
        if (filters.disabled === "no" && f.disabled) return false;
        if (filters.enabledByDefault === "yes" && !f.enabledByDefault) return false;
        if (filters.enabledByDefault === "no" && f.enabledByDefault) return false;
        if (filters.overwrite === "yes" && !f.overwrite) return false;
        if (filters.overwrite === "no" && f.overwrite) return false;
        if (filters.profile === "none" && f.profiles.length > 0) return false;
        if (filters.profile !== "all" && filters.profile !== "none" && !f.profiles.includes(filters.profile)) return false;
        if (!q) return true;
        return (
          f.path.toLowerCase().includes(q) ||
          (f.displayName?.toLowerCase().includes(q) ?? false) ||
          (f.description?.toLowerCase().includes(q) ?? false) ||
          (f.modId?.toLowerCase().includes(q) ?? false) ||
          f.sha1.toLowerCase().includes(q)
        );
      })
      , sortKey, sortDirection);
  }, [files, filters, searchQuery, searching, sortKey, sortDirection]);

  // Файлы, видимые в текущем представлении (для «выбрать всё»): в дереве
  // видна вся сборка, в поиске — совпадения.
  const visibleFiles = searching ? searchResults : files;
  const allVisibleSelected =
    visibleFiles.length > 0 && visibleFiles.every((f) => selected.has(f.id));
  const progressiveKey = `${searching ? query : ""}|${JSON.stringify(filters)}|${sortKey}|${sortDirection}`;
  const [visibleFileLimit, showMoreFiles] = useProgressiveLimit(
    visibleFiles.length,
    progressiveKey,
  );
  const renderedFiles = visibleFiles.slice(0, visibleFileLimit);

  // Индекс последнего клика — якорь для shift-выделения.
  const anchorIdx = useRef<number | null>(null);

  function toggleOne(id: number, e?: { shiftKey?: boolean }) {
    // Shift+клик выделяет диапазон от якоря до текущей строки.
    if (e?.shiftKey && anchorIdx.current !== null) {
      const ids = visibleFiles.map((f) => f.id);
      const cur = ids.indexOf(id);
      if (cur >= 0) {
        const from = Math.min(anchorIdx.current, cur);
        const to = Math.max(anchorIdx.current, cur);
        const range = ids.slice(from, to + 1);
        setSelected((prev) => new Set([...prev, ...range]));
        return;
      }
    }
    anchorIdx.current = visibleFiles.findIndex((f) => f.id === id);
    setSelected((cur) => {
      const next = new Set(cur);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  const toggleAllVisible = useCallback(() => {
    setSelected((cur) => {
      const next = new Set(cur);
      if (allVisibleSelected) {
        for (const f of visibleFiles) next.delete(f.id);
      } else {
        for (const f of visibleFiles) next.add(f.id);
      }
      return next;
    });
  }, [allVisibleSelected, visibleFiles]);

  function clearSelection() {
    setSelected(new Set());
  }

  async function removeFile(f: BuildFile) {
    const ok = await confirm({
      title: "Удалить файл?",
      body: f.path,
      confirmText: "Удалить",
      danger: true,
    });
    if (!ok) return;
    try {
      await api.deleteFile(f.id);
      toast.success("Файл удалён");
      onChanged();
    } catch (err) {
      toast.error(
        err instanceof ApiError ? err.message : "Не удалось удалить файл",
      );
    }
  }

  async function saveFile(f: BuildFile, patch: Partial<BuildFile>) {
    await api.updateFile(f.id, {
      side: patch.side,
      kind: patch.kind,
      optional: patch.optional,
      enabledByDefault: patch.enabledByDefault,
      overwrite: patch.overwrite,
      disabled: patch.disabled,
      // null передаём как null (сервер: «очистить»), а не проглатываем в
      // undefined («не менять») — иначе очистка modId/displayName/ description
      // в редакторе свойств молча не работает.
      modId: patch.modId,
      displayName: patch.displayName,
      description: patch.description,
      profiles: patch.profiles,
    });
    toast.success("Файл обновлён");
    onChanged();
  }

  // Применяет один и тот же патч ко всем выбранным файлам.
  /** Профили, отмеченные у ВСЕХ выделенных файлов (для состояния чипов). */
  const profilesOfSelected = useMemo(() => {
    const sel = files.filter((f) => selected.has(f.id));
    if (sel.length === 0) return new Set<string>();
    const first = new Set(sel[0].profiles);
    for (const f of sel.slice(1)) {
      for (const k of first) {
        if (!f.profiles.includes(k)) first.delete(k);
      }
    }
    return first;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [files, selected]);

  // Состояние сегмент-кнопок BulkBar: признак «у всех выбранных файлов
  // значение поля равно этому» — для aria-pressed и подсветки active.
  const selCommon = useMemo(() => {
    const sel = files.filter((f) => selected.has(f.id));
    const every = (pred: (f: BuildFile) => boolean) =>
      sel.length > 0 && sel.every(pred);
    return {
      side: sel.length > 0 ? (sel.every((f) => f.side === sel[0].side) ? sel[0].side : null) : null,
      kind: sel.length > 0 ? (sel.every((f) => f.kind === sel[0].kind) ? sel[0].kind : null) : null,
      optional: every((f) => f.optional),
      enabledByDefault: every((f) => f.enabledByDefault),
      overwrite: every((f) => f.overwrite),
      disabled: every((f) => f.disabled),
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [files, selected]);

  /** Переключить членство всех выделенных файлов в профиле. */
  function bulkToggleProfile(key: string) {
    const sel = files.filter((f) => selected.has(f.id));
    const allHave = sel.length > 0 && sel.every((f) => f.profiles.includes(key));
    const patchProfiles = (cur: string[]): string[] =>
      allHave ? cur.filter((k) => k !== key) : [...new Set([...cur, key])];
    void bulkPatchProfiles(sel, key, patchProfiles, allHave);
  }

  /**
   * Общий прогон массовой операции: последовательные запросы с прогрессом
   * «N из M» в BulkBar. При частичном сбое выделяются только неудавшиеся
   * файлы (к ним прикладывается серверное сообщение), BulkBar показывает
   * кнопку «Повторить для N неудавшихся» — по образцу
   * FileUpload.uploadAll(true).
   */
  async function runBulk(
    sel: BuildFile[],
    action: (f: BuildFile) => Promise<void>,
  ): Promise<BuildFile[]> {
    if (sel.length === 0) {
      // Новый прогон обнуляет итоги прошлого (даже пустой no-op).
      setBulkFailures(null);
      return [];
    }
    setBulkBusy(true);
    setBulkProgress({ done: 0, total: sel.length });
    const failedFiles: { file: BuildFile; error: string }[] = [];
    let done = 0;
    for (const f of sel) {
      try {
        await action(f);
      } catch (err) {
        failedFiles.push({
          file: f,
          error: err instanceof ApiError ? err.message : "Ошибка запроса",
        });
      }
      done++;
      setBulkProgress({ done, total: sel.length });
    }
    setBulkBusy(false);
    setBulkProgress(null);
    // Успешные строки выпадают из выделения; остаются только неудавшиеся —
    // их видно в списке и можно повторить одним кликом.
    if (failedFiles.length > 0) {
      const failedIds = new Set(failedFiles.map((x) => x.file.id));
      setSelected((cur) => new Set([...cur].filter((id) => failedIds.has(id))));
      setBulkFailures(failedFiles);
    } else {
      setBulkFailures(null);
    }
    lastBulkAction.current = action;
    return failedFiles.map((x) => x.file);
  }

  /** Повторить последнюю массовую операцию для неудавшихся строк. */
  async function retryBulkFailed() {
    const action = lastBulkAction.current;
    if (!action || !bulkFailures || bulkFailures.length === 0) return;
    await runBulk(
      bulkFailures.map((x) => x.file),
      action,
    );
    onChanged();
  }

  async function bulkPatchProfiles(
    sel: BuildFile[],
    key: string,
    patchProfiles: (cur: string[]) => string[],
    removing: boolean,
  ) {
    if (sel.length === 0) return;
    // Файлы вне профиля и «добавляем» — патчим только членство.
    const targets = sel.filter((f) => {
      const next = patchProfiles(f.profiles);
      return !(next.length === f.profiles.length && next.every((k) => f.profiles.includes(k)));
    });
    const failed = await runBulk(targets, async (f) => {
      await api.updateFile(f.id, { profiles: patchProfiles(f.profiles) });
    });
    const profileName = modProfiles.find((p) => p.key === key)?.name ?? key;
    const applied = targets.length - failed.length;
    if (failed.length) {
      toast.error(
        `${profileName}: применено к ${applied}, не удалось: ${failed.length}`,
      );
    } else if (targets.length > 0) {
      toast.success(
        removing
        ? `${profileName}: убрано из ${pluralRu(targets.length, 'файл', 'файла', 'файлов')}`
          : `${profileName}: добавлено ${pluralRu(targets.length, 'файл', 'файла', 'файлов')}`,
      );
    }
    onChanged();
  }

  async function bulkPatch(patch: Partial<BuildFile>, label: string) {
    const sel = files.filter((f) => selected.has(f.id));
    if (sel.length === 0) return;
    const failed = await runBulk(sel, async (f) => {
      await api.updateFile(f.id, {
        side: patch.side,
        kind: patch.kind,
        optional: patch.optional,
        enabledByDefault: patch.enabledByDefault,
        overwrite: patch.overwrite,
        disabled: patch.disabled,
        profiles: patch.profiles,
      });
    });
    if (failed.length) {
      toast.error(
        `${label}: применено к ${sel.length - failed.length}, не удалось: ${failed.length}`,
      );
    } else {
      toast.success(`${label}: ${pluralRu(sel.length, 'файл', 'файла', 'файлов')}`);
    }
    onChanged();
  }

  /** Обёртка bulkPatchDir удалена вместе с навигацией по папкам: массовые
   *  правки теперь только по выделению (дерево делает все файлы видимыми). */

  async function bulkDelete() {
    const sel = files.filter((f) => selected.has(f.id));
    if (sel.length === 0) return;
    // В подтверждении показываем первые пути — удаляемое видно до клика.
    const preview = sel
      .slice(0, 8)
      .map((f) => f.path)
      .join("\n");
    const more = sel.length > 8 ? `\n…и ещё ${sel.length - 8}` : "";
    const ok = await confirm({
      title: "Удалить выбранные файлы?",
      body: `Будет удалено ${pluralRu(sel.length, 'файл', 'файла', 'файлов')}:\n${preview}${more}`,
      confirmText: "Удалить всё",
      danger: true,
    });
    if (!ok) return;
    const failed = await runBulk(sel, async (f) => {
      await api.deleteFile(f.id);
    });
    if (failed.length) {
      toast.error(
        `Удалено файлов: ${sel.length - failed.length}, не удалось: ${failed.length}`,
      );
    } else {
      clearSelection();
      toast.success(`Удалено ${pluralRu(sel.length, 'файл', 'файла', 'файлов')}`);
    }
    onChanged();
  }

  async function removeFolder(folder: FolderEntry) {
    const prefix = folder.path + "/";
    const victims = files.filter((f) => f.path.startsWith(prefix));
    const ok = await confirm({
      title: "Удалить папку?",
      body: `${folder.path} — ${pluralRu(victims.length, 'будет удалён файл', 'будут удалены файла', 'будут удалены файлов')}`,
      confirmText: "Удалить всё",
      danger: true,
    });
    if (!ok) return;
    setBulkBusy(true);
    let failed = 0;
    for (const f of victims) {
      try {
        await api.deleteFile(f.id);
      } catch {
        failed++;
      }
    }
    setBulkBusy(false);
    if (failed) {
      toast.error(`Не удалось удалить файлов: ${failed}`);
    } else {
      toast.success(`Папка удалена (${pluralRu(victims.length, 'файл', 'файла', 'файлов')})`);
    }
    onChanged();
  }

  // Скачивает папку одним zip-архивом. Пока сервер собирает архив —
  // в меню пункта меняем подпись, повторный клик блокируем.
  async function downloadFolder(folder: FolderEntry) {
    if (archivingFolder) return;
    setArchivingFolder(folder.path);
    try {
      await api.downloadFolderArchive(buildId, folder.path);
    } catch (err) {
      toast.error(
        err instanceof ApiError
          ? err.message
          : "Не удалось скачать папку",
      );
    } finally {
      setArchivingFolder(null);
    }
  }

  const empty = files.length === 0;

  // Быстрое переименование/перемещение одного файла через единый PATCH.
  async function renameFile(f: BuildFile, nextPath: string) {
    const error = validateMinecraftPath(nextPath);
    if (error) { toast.error(error); return; }
    const cleanPath = nextPath.trim().replace(/\/+$/, "");
    if (cleanPath === f.path) return;
    try {
      await api.updateFile(f.id, { path: cleanPath });
      toast.success("Файл переименован");
      setRenaming(null);
      onChanged();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось переименовать файл");
    }
  }

  // Массовый перенос выделения в папку: батч с общим прогрессом.
  async function moveFiles(targetDir: string) {
    const list = moving ?? [];
    if (list.length === 0) return;
    const dir = targetDir.trim().replace(/\/+$/, "");
    const error = dir ? validateMinecraftPath(`${dir}/placeholder`) : null;
    if (error) { toast.error(error); return; }
    const failed = await runBulk(list, async (f) => {
      const nextPath = dir ? `${dir}/${baseName(f.path)}` : baseName(f.path);
      await api.updateFile(f.id, { path: nextPath });
    });
    if (failed.length) toast.error(`Перенесено: ${list.length - failed.length}, ошибок: ${failed.length}`);
    else toast.success(`Перенесено файлов: ${list.length}`);
    setMoving(null);
    onChanged();
  }

  // Переносит папку: каждый файл получает новый префикс пути.
  async function renameFolder(folder: FolderEntry, nextPath: string) {
    const error = validateMinecraftPath(`${nextPath}/x`);
    if (error) { toast.error(error); return; }
    const nextDir = nextPath.trim().replace(/\/+$/, "");
    if (nextDir === folder.path) return;
    const prefix = `${folder.path}/`;
    const victims = files.filter((f) => f.path.startsWith(prefix));
    const failed = await runBulk(victims, async (f) => {
      await api.updateFile(f.id, { path: `${nextDir}/${f.path.slice(prefix.length)}` });
    });
    if (failed.length) toast.error(`Перенесено: ${victims.length - failed.length}, ошибок: ${failed.length}`);
    else toast.success("Папка переименована");
    setRenamingFolder(null);
    onChanged();
  }

  // Создаёт пустой файл по пути и открывает редактор. Папки материализуются
  // сервером сами — путь вводится целиком (напр. `config/options.txt`).
  async function createFile(name: string) {
    const fileName = name.trim().replace(/^\/+/, "");
    if (!fileName) return;
    const path = fileName;
    if (files.some((f) => f.path === path)) {
      toast.error("Файл с таким путём уже есть");
      return;
    }
    try {
      const created = await api.createFile(buildId, {
        path,
        kind: guessKind(path),
        side: "both",
      });
      toast.success("Файл создан");
      onChanged();
      if (isEditable(created)) setEditing(created);
    } catch (err) {
      toast.error(
        err instanceof ApiError ? err.message : "Не удалось создать файл",
      );
    }
  }

  /** Правый клик по пустому месту: создание файла и утилиты. */
  function onBackgroundMenu(e: React.MouseEvent) {
    // Не открываем фоновое меню, если клик пришёл по строке/кнопке — у них свои.
    if (e.target instanceof Element && e.target.closest(".fm-row, .fm-toolbar, button, input, a, label")) {
      return;
    }
    menu(e, {
      title: ".minecraft",
      items: [
        {
          label: "Создать файл",
          icon: <IconPlus size={15} />,
          onSelect: () => setCreating("file"),
        },
        ...(activeFilters
          ? [
              {
                label: "Сбросить фильтры",
                icon: <IconFilter size={15} />,
                onSelect: () => setFilters(EMPTY_FILTERS),
              },
            ]
          : []),
        {
          label: "Скопировать ссылку на manifest",
          icon: <IconCopy size={15} />,
          onSelect: () => void copyPublicLink("/manifest", "Ссылка на manifest"),
        },
      ],
    });
  }

  // Рекурсивный рендер дерева папок: свёрнутая нода скрывает поддерево.
  // Отступ ступени — через paddingLeft (дерево «плоское» в DOM, поэтому
  // выделение/клавиатура работают по-прежнему).
  function renderNodes(nodes: TreeNode[], depth: number): ReactNode {
    return nodes.map((node) => {
      const isCollapsed = collapsed.has(node.path);
      const folderSel = folderSelectionState(node);
      const folderSelected = collectTreeIds(node).filter((id) => selected.has(id)).length;
      return (
        <Fragment key={node.path}>
          <div
            className={`fm-row folder${dragOverDir === node.path ? " fm-drop-target" : ""}`}
            style={treeIndent(depth)}
            // Строка папки — drop-цель: файлы, брошенные на неё, попадают
            // в эту папку (dirOverride в очереди загрузки).
            onDragEnter={(e) => {
              if (!hasFiles(e)) return;
              e.preventDefault();
              setDragOverDir(node.path);
            }}
            onDragOver={(e) => {
              if (!hasFiles(e)) return;
              e.preventDefault();
              // Менеджерский dragover не нужен: глубину считает enter/leave.
              e.stopPropagation();
              e.dataTransfer.dropEffect = "copy";
            }}
            onDragLeave={(e) => {
              if (!hasFiles(e)) return;
              // Переходы между детьми строки (иконка, текст) — не выход.
              if (e.currentTarget.contains(e.relatedTarget as Node)) return;
              // Гасим только свою папку: dragenter соседа может уже сработать.
              setDragOverDir((cur) => (cur === node.path ? null : cur));
            }}
            onDrop={(e) => {
              if (!hasFiles(e)) return;
              e.preventDefault();
              // Без stopPropagation сработает дроп менеджера — файлы уйдут
              // в общую целевую папку, а не в эту.
              e.stopPropagation();
              setDragOverDir(null);
              uploadRef.current?.addFromDataTransfer(e.dataTransfer, node.path);
              // Очередь ниже списка — без прокрутки дроп выглядит «пропавшим».
              window.setTimeout(() => uploadRef.current?.scrollIntoQueue(), 150);
            }}
            onContextMenu={(e) => {
              if ((e.target as HTMLElement).closest("button")) return;
              e.preventDefault();
              const kebab = e.currentTarget.querySelector<HTMLButtonElement>(".fm-folder-menu");
              if (kebab) {
                kebab.dispatchEvent(
                  new MouseEvent("click", { bubbles: true, cancelable: true }),
                );
              }
            }}
          >
            {/* Чекбокс содержимого папки: выделяет/снимает всё поддерево,
                дальше работают массовые операции BulkBar. */}
            <label className="fm-check">
              <input
                type="checkbox"
                checked={folderSel !== "none"}
                ref={(el) => {
                  if (el) el.indeterminate = folderSel === "some";
                }}
                onChange={(e) => selectFolder(node, e.target.checked)}
                onClick={(e) => e.stopPropagation()}
                aria-label={`Выделить содержимое папки ${node.name} (${node.fileCount})`}
                title={`Выделить всё содержимое (${node.fileCount})`}
              />
            </label>
            <button
              type="button"
              className="fm-tree-toggle"
              aria-expanded={!isCollapsed}
              aria-label={isCollapsed ? `Развернуть ${node.name}` : `Свернуть ${node.name}`}
              onClick={() => toggleFolder(node.path)}
            >
              <IconChevronRight size={14} className={`fm-tree-chevron${isCollapsed ? "" : " open"}`} />
            </button>
            <button className="fm-main" title={node.path} aria-expanded={!isCollapsed} onClick={() => toggleFolder(node.path)}>
              <IconFolder size={17} className="fm-icon folder" />
              <span className="fm-folder-text">
                <span className="fm-name">{node.name}</span>
                <span className="fm-meta muted">
                  {fileCount(node.fileCount)} · {formatSize(node.totalSize)}
                  {folderSelected > 0 && ` · выбрано ${folderSelected}`}
                </span>
              </span>
            </button>
            <div className="fm-actions">
              <button
                className="danger icon-only"
                aria-label="Удалить папку"
                disabled={archivingFolder !== null}
                onClick={() => removeFolder(node)}
              >
                <IconTrash size={15} />
              </button>
              <button
                type="button"
                className="icon-only fm-folder-menu"
                aria-label={`Меню папки ${node.name}`}
                onClick={(e) =>
                  menu(e, {
                    title: node.name,
                    items: [
                      {
                        label: isCollapsed ? "Развернуть" : "Свернуть",
                        icon: <IconChevronRight size={15} />,
                        onSelect: () => toggleFolder(node.path),
                      },
                      {
                        label: `Выделить содержимое (${node.fileCount})`,
                        icon: <IconCheck size={15} />,
                        onSelect: () => selectFolder(node, true),
                      },
                      "-",
                      {
                        label: "Переименовать / переместить папку",
                        icon: <IconMove size={15} />,
                        onSelect: () => setRenamingFolder(node),
                      },
                      {
                        label:
                          archivingFolder === node.path
                            ? `Готовлю архив… (${fileCount(node.fileCount)})`
                            : `Скачать папку (${node.fileCount})`,
                        icon: <IconDownload size={15} />,
                        disabled: archivingFolder !== null,
                        onSelect: () => void downloadFolder(node),
                      },
                      {
                        label: `Удалить папку (${node.fileCount})`,
                        icon: <IconTrash size={15} />,
                        danger: true,
                        disabled: archivingFolder !== null,
                        onSelect: () => removeFolder(node),
                      },
                    ],
                  })
                }
              >
                <IconSettings size={15} />
              </button>
            </div>
          </div>
          {!isCollapsed && (
            <>
              {renderNodes(node.children, depth + 1)}
              {node.files.map((f) => (
                <div key={f.id} style={treeIndent(depth + 1)}>
                  <FileRow
                    file={f}
                    selected={selected.has(f.id)}
                    active={editingProps?.id === f.id}
                    onToggle={(e) => toggleOne(f.id, e)}
                    onDelete={() => removeFile(f)}
                    onEditProps={() => setEditingProps(f)}
                    onEdit={() => setEditing(f)}
                    onRename={() => setRenaming(f)}
                    onMove={() => setMoving([f])}
                    onPreview={() => setPreview(f)}
                    modProfiles={modProfiles}
                    filters={filters}
                    onFilterProfile={filterByProfile}
                  />
                </div>
              ))}
            </>
          )}
        </Fragment>
      );
    });
  }

  return (
    <div
      className={`fm${dragDepth > 0 ? " fm-dragging" : ""}`}
      onDragEnter={onManagerDragEnter}
      onDragOver={onManagerDragOver}
      onDragLeave={onManagerDragLeave}
      onDrop={onManagerDrop}
      // Capture: внутренняя дропзона зовёт stopPropagation, и без этого
      // счётчик dragDepth зависал > 0 (рамка «fm-dragging» навсегда).
      onDropCapture={() => setDragDepth(0)}
      onContextMenu={onBackgroundMenu}
    >
      <div className="fm-toolbar fm-toolbar--mobile-sticky">
        {/* Счётчики сборки вместо хлебных крошек: дерево показывает всю
            сборку сразу, навигация по папкам больше не нужна. */}
        <div className="fm-counters muted" title="Файлов · модов · опциональных · отключённых · размер">
          <span><strong>{counts.total}</strong> {pluralRu(counts.total, "файл", "файла", "файлов")}</span>
          <span>·</span>
          <span>модов: <strong>{counts.mods}</strong></span>
          <span>·</span>
          <span>опц.: <strong>{counts.optional}</strong></span>
          <span>·</span>
          <span>откл.: <strong>{counts.disabled}</strong></span>
          <span>·</span>
          <span><strong>{formatSize(counts.size)}</strong></span>
        </div>
        <div className="spacer" />
        <NewMenu onFile={() => setCreating("file")} />
        <button
          type="button"
          className="secondary icon-btn fm-modsearch-btn"
          aria-label="Найти и установить моды из Modrinth/CurseForge"
          title="Найти и установить моды из Modrinth/CurseForge"
          onClick={() => setModSearchOpen(true)}
        >
          <IconPuzzle size={15} />
          <span className="fm-modsearch-btn__label">Найти моды</span>
        </button>
        <button
          type="button"
          className="icon-only"
          aria-label="Профили модов (пресеты для лаунчера)"
          onClick={() => setProfilesOpen(true)}
        >
          <IconLayers size={15} />
        </button>
        <button
          type="button"
          className="secondary icon-btn fm-manifest-btn"
          aria-label="Скопировать ссылку на manifest"
          onClick={() => copyPublicLink("/manifest", "Ссылка на manifest")}
        >
          <IconCopy size={15} />
          <span className="fm-manifest-btn__label">manifest</span>
        </button>
        <label className="fm-sort" title="Сортировка списка">
          <IconSort size={14} />
          <select
            aria-label="Сортировать файлы"
            value={sortKey}
            onChange={(e) => setSortKey(e.target.value as FileSortKey)}
          >
            <option value="path">По пути</option>
            <option value="size">По размеру</option>
            <option value="kind">По типу</option>
            <option value="status">По статусу</option>
          </select>
          <button
            type="button"
            className="fm-sort-dir"
            aria-label={sortDirection === "asc" ? "Сортировать по возрастанию" : "Сортировать по убыванию"}
            title={sortDirection === "asc" ? "По возрастанию" : "По убыванию"}
            onClick={() => setSortDirection((d) => (d === "asc" ? "desc" : "asc"))}
          >
            {sortDirection === "asc" ? "↑" : "↓"}
          </button>
        </label>
        <div className="search">
          <IconSearch />
          <input
            placeholder="Поиск"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        {searching && (
          <span className="fm-file-count muted">
            {searchResults.length !== files.length
              ? `${searchResults.length} из ${files.length}`
              : searchResults.length}
          </span>
        )}
        <button
          className={`fm-filter-btn${filtersOpen ? " active" : ""}${activeFilters ? " has-filters" : ""}`}
          onClick={() => setFiltersOpen((v) => !v)}
        >
          <IconFilter size={15} />
          Фильтры
          {activeFilters && <span className="fm-filter-badge" />}
        </button>
      </div>

      {activeFilters && (
        <div className="fm-chips">
          {filters.kind !== "all" && (
            <span className="fm-chip">
              Тип: {kindLabel(filters.kind)}
              <button type="button" className="fm-chip-x" aria-label={`Убрать фильтр: тип ${kindLabel(filters.kind)}`} onClick={() => setFilters((f) => ({ ...f, kind: "all" }))}>×</button>
            </span>
          )}
          {filters.side !== "all" && (
            <span className="fm-chip">
              {sideLabel(filters.side)}
              <button type="button" className="fm-chip-x" aria-label={`Убрать фильтр: ${sideLabel(filters.side)}`} onClick={() => setFilters((f) => ({ ...f, side: "all" }))}>×</button>
            </span>
          )}
          {filters.optional === "yes" && (
            <span className="fm-chip">
              Опциональные
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: опциональные" onClick={() => setFilters((f) => ({ ...f, optional: "all" }))}>×</button>
            </span>
          )}
          {filters.optional === "no" && (
            <span className="fm-chip">
              Обязательные
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: обязательные" onClick={() => setFilters((f) => ({ ...f, optional: "all" }))}>×</button>
            </span>
          )}
          {filters.disabled === "yes" && (
            <span className="fm-chip">
              Отключённые
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: отключённые" onClick={() => setFilters((f) => ({ ...f, disabled: "all" }))}>×</button>
            </span>
          )}
          {filters.disabled === "no" && (
            <span className="fm-chip">
              Включённые
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: включённые" onClick={() => setFilters((f) => ({ ...f, disabled: "all" }))}>×</button>
            </span>
          )}
          {filters.enabledByDefault === "yes" && (
            <span className="fm-chip">
              Вкл. по умолч.
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: включённые по умолчанию" onClick={() => setFilters((f) => ({ ...f, enabledByDefault: "all" }))}>×</button>
            </span>
          )}
          {filters.enabledByDefault === "no" && (
            <span className="fm-chip">
              Выкл. по умолч.
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: выключенные по умолчанию" onClick={() => setFilters((f) => ({ ...f, enabledByDefault: "all" }))}>×</button>
            </span>
          )}
          {filters.overwrite === "yes" && (
            <span className="fm-chip">
              Перезапись
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: перезапись" onClick={() => setFilters((f) => ({ ...f, overwrite: "all" }))}>×</button>
            </span>
          )}
          {filters.overwrite === "no" && (
            <span className="fm-chip">
              Без перезаписи
              <button type="button" className="fm-chip-x" aria-label="Убрать фильтр: без перезаписи" onClick={() => setFilters((f) => ({ ...f, overwrite: "all" }))}>×</button>
            </span>
          )}
          <button className="fm-chip fm-chip-reset" onClick={() => setFilters(EMPTY_FILTERS)}>
            Сбросить все
          </button>
        </div>
      )}

      <div className="fm-quick-filters" aria-label="Быстрые фильтры">
        <button type="button" className="fm-quick-chip" onClick={() => setFilters({ ...EMPTY_FILTERS, kind: "mod" })}>🧩 Все моды</button>
        <button type="button" className="fm-quick-chip" onClick={() => setFilters({ ...EMPTY_FILTERS, kind: "config" })}>⚙️ Конфиги</button>
        <button type="button" className="fm-quick-chip" onClick={() => setFilters({ ...EMPTY_FILTERS, disabled: "yes" })}>🚫 Отключённые</button>
        <button type="button" className="fm-quick-chip" onClick={() => setSortKey("size")}>↕ По размеру</button>
      </div>

      {filtersOpen && (
        <div className="fm-filter-panel">
          <div className="fm-filter-group">
            <span className="fm-filter-label">Тип</span>
            <div className="fm-filter-options">
              {(["all", ...KIND_FILTERS] as const).map((k) => (
                <button
                  key={k}
                  className={`fm-filter-opt${filters.kind === k ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, kind: k }))}
                >
                  {k === "all" ? "все" : kindLabel(k)}
                </button>
              ))}
            </div>
          </div>
          <div className="fm-filter-group">
            <span className="fm-filter-label">Сторона</span>
            {/* «Все» = любой стороной (значение фильтра). */}
            <SidePicker<ModSide | "all">
              value={filters.side as ModSide | "all"}
              allowAll
              onChange={(side) => setFilters((f) => ({ ...f, side }))}
            />
          </div>
          <div className="fm-filter-group">
            <span className="fm-filter-label">Опциональность</span>
            <div className="fm-filter-options">
              {(["all", "yes", "no"] as const).map((v) => (
                <button
                  key={v}
                  className={`fm-filter-opt${filters.optional === v ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, optional: v }))}
                >
                  {v === "all" ? "все" : v === "yes" ? "опц." : "обяз."}
                </button>
              ))}
            </div>
          </div>
          <div className="fm-filter-group">
            <span className="fm-filter-label">Статус</span>
            <div className="fm-filter-options">
              {(["all", "yes", "no"] as const).map((v) => (
                <button
                  key={v}
                  className={`fm-filter-opt${filters.disabled === v ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, disabled: v }))}
                >
                  {v === "all" ? "все" : v === "yes" ? "откл." : "вкл."}
                </button>
              ))}
            </div>
          </div>
          <div className="fm-filter-group">
            <span className="fm-filter-label">По умолчанию</span>
            <div className="fm-filter-options">
              {(["all", "yes", "no"] as const).map((v) => (
                <button
                  key={v}
                  className={`fm-filter-opt${filters.enabledByDefault === v ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, enabledByDefault: v }))}
                >
                  {v === "all" ? "все" : v === "yes" ? "вкл." : "выкл."}
                </button>
              ))}
            </div>
          </div>
          <div className="fm-filter-group">
            <span className="fm-filter-label">Перезапись</span>
            <div className="fm-filter-options">
              {(["all", "yes", "no"] as const).map((v) => (
                <button
                  key={v}
                  className={`fm-filter-opt${filters.overwrite === v ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, overwrite: v }))}
                >
                  {v === "all" ? "все" : v === "yes" ? "да" : "нет"}
                </button>
              ))}
            </div>
          </div>
          {modProfiles.length > 0 && (
            <div className="fm-filter-group">
              <span className="fm-filter-label">Профиль</span>
              <div className="fm-filter-options">
                <button
                  className={`fm-filter-opt${filters.profile === "all" ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, profile: "all" }))}
                >
                  все
                </button>
                {modProfiles.map((p) => (
                  <button
                    key={p.key}
                    className={`fm-filter-opt${filters.profile === p.key ? " active" : ""}`}
                    onClick={() => setFilters((f) => ({ ...f, profile: p.key }))}
                  >
                    <McText text={p.name} />
                  </button>
                ))}
                <button
                  className={`fm-filter-opt${filters.profile === "none" ? " active" : ""}`}
                  onClick={() => setFilters((f) => ({ ...f, profile: "none" }))}
                >
                  общие
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      <FileUpload
        ref={uploadRef}
        buildId={buildId}
        onUploaded={onChanged}
        modProfiles={modProfiles}
        existingPaths={files.map((f) => f.path)}
      />

      {selected.size > 0 && (
        <BulkBar
          count={selected.size}
          busy={bulkBusy}
          progress={bulkProgress}
          failures={bulkFailures}
          common={selCommon}
          modProfiles={modProfiles}
          selectedProfiles={profilesOfSelected}
          onToggleProfile={bulkToggleProfile}
          onMove={() => {
            const sel = files.filter((f) => selected.has(f.id));
            if (sel.length) setMoving(sel);
          }}
          onSide={(s) => bulkPatch({ side: s }, `Сторона → ${sideLabel(s)}`)}
          onKind={(k) => bulkPatch({ kind: k }, `Тип → ${kindLabel(k)}`)}
          onOptional={(v) =>
            bulkPatch(
              { optional: v },
              v ? "Помечены опциональными" : "Сняты опциональные",
            )
          }
          onEnabled={(v) =>
            bulkPatch(
              { enabledByDefault: v },
              v ? "Вкл. по умолчанию" : "Выкл. по умолчанию",
            )
          }
          onOverwrite={(v) =>
            bulkPatch(
              { overwrite: v },
              v ? "Перезаписывать" : "Не перезаписывать",
            )
          }
          onDisabled={(v) =>
            bulkPatch(
              { disabled: v },
              v ? "Отключены" : "Включены",
            )
          }
          onDelete={bulkDelete}
          onClear={() => {
            setBulkFailures(null);
            clearSelection();
          }}
          onRetryFailed={() => void retryBulkFailed()}
        />
      )}

      {searching ? (
        searchResults.length === 0 ? (
          <p className="muted fm-empty">Ничего не найдено.</p>
        ) : (
          <div className="fm-list">
            <SelectAllRow
              checked={allVisibleSelected}
              count={visibleFiles.length}
              onToggle={toggleAllVisible}
            />
            {renderedFiles.map((f) => (
              <FileRow
                key={f.id}
                file={f}
                selected={selected.has(f.id)}
                active={editingProps?.id === f.id}
                onToggle={(e) => toggleOne(f.id, e)}
                onDelete={() => removeFile(f)}
                onEditProps={() => setEditingProps(f)}
                onEdit={() => setEditing(f)}
                onRename={() => setRenaming(f)}
                onMove={() => setMoving([f])}
                onPreview={() => setPreview(f)}
                modProfiles={modProfiles}
                filters={filters}
                onFilterProfile={filterByProfile}
                onOpenDir={(d) => {
                  setQuery("");
                  setFilters(EMPTY_FILTERS);
                  revealDir(d);
                }}
              />
            ))}
            <ProgressiveMore
              shown={renderedFiles.length}
              total={searchResults.length}
              onShowMore={showMoreFiles}
            />
          </div>
        )
      ) : (
        <div className="fm-list">
          {empty && (
            <p className="muted fm-empty">
              Файлов пока нет. Перетащите их в зону загрузки ниже или воспользуйтесь
              поиском модов.
            </p>
          )}

          {files.length > 0 && (
            <SelectAllRow
              checked={allVisibleSelected}
              count={visibleFiles.length}
              onToggle={toggleAllVisible}
            />
          )}

          {renderNodes(tree, 0)}
        </div>
      )}

      {renaming && (
        <PromptDialog
          key="rename"
          title="Переименовать файл"
          label="Новый путь в .minecraft"
          placeholder="напр. config/options.txt"
          confirmText="Сохранить"
          initialValue={renaming.path}
          onCancel={() => setRenaming(null)}
          onSubmit={async (value) => { await renameFile(renaming, value); }}
        />
      )}

      {renamingFolder && (
        <PromptDialog
          key="rename-folder"
          title={`Переименовать папку ${baseName(renamingFolder.path)}`}
          label="Новый путь папки в .minecraft"
          placeholder="напр. config/subdir"
          confirmText="Сохранить"
          initialValue={renamingFolder.path}
          onCancel={() => setRenamingFolder(null)}
          onSubmit={async (value) => { await renameFolder(renamingFolder, value); }}
        />
      )}

      {moving && (
        <MoveDialog
          files={moving}
          folders={collectFolderPaths(files)}
          onCancel={() => setMoving(null)}
          onSubmit={async (dir) => { await moveFiles(dir); }}
        />
      )}

      {preview && (
        <FilePreviewDialog file={preview} onClose={() => setPreview(null)} />
      )}

      {editing && (
        <FileEditor
          file={editing}
          onClose={() => setEditing(null)}
          onSaved={onChanged}
        />
      )}

      {editingProps && (
        <FileSettingsDrawer
          file={editingProps}
          profiles={modProfiles}
          onClose={() => setEditingProps(null)}
          onSave={async (patch) => {
            await saveFile(editingProps, patch);
          }}
        />
      )}

      {profilesOpen && (
        <ModProfilesDialog
          buildId={buildId}
          profiles={modProfiles}
          files={files}
          onClose={() => setProfilesOpen(false)}
          onChanged={onChanged}
        />
      )}

      {modSearchOpen && (
        <ModSearch
          build={build}
          files={files}
          onClose={() => setModSearchOpen(false)}
          onInstalled={onChanged}
        />
      )}

      {creating && (
        <PromptDialog
          title="Создать файл"
          label="Путь в .minecraft (папки создадутся сами, напр. config/options.txt)"
          placeholder="напр. config/options.txt"
          confirmText="Создать"
          onCancel={() => setCreating(null)}
          onSubmit={async (value) => {
            await createFile(value);
            setCreating(null);
          }}
        />
      )}
    </div>
  );
}

function BulkBar({
  count,
  busy,
  progress,
  failures,
  common,
  modProfiles,
  selectedProfiles,
  onSide,
  onKind,
  onOptional,
  onEnabled,
  onOverwrite,
  onDisabled,
  onToggleProfile,
  onMove,
  onDelete,
  onClear,
  onRetryFailed,
}: {
  count: number;
  busy: boolean;
  /** Прогресс массовой операции «N из M»; null — операция не идёт. */
  progress: { done: number; total: number } | null;
  /** Неудавшиеся строки последней массовой операции (частичный сбой). */
  failures: { file: BuildFile; error: string }[] | null;
  /** Значения, общие для всех выделенных файлов (aria-pressed кнопок). */
  common: {
    side: string | null;
    kind: string | null;
    optional: boolean;
    enabledByDefault: boolean;
    overwrite: boolean;
    disabled: boolean;
  };
  modProfiles: ModProfile[];
  /** Профили, отмеченные у ВСЕХ выделенных файлов (для «вкл/выкл»-чипов). */
  selectedProfiles: Set<string>;
  onSide: (s: string) => void;
  onKind: (k: string) => void;
  onOptional: (v: boolean) => void;
  onEnabled: (v: boolean) => void;
  onOverwrite: (v: boolean) => void;
  onDisabled: (v: boolean) => void;
  /** Переключить членство выделенных файлов в профиле. */
  onToggleProfile: (key: string) => void;
  onMove: () => void;
  onDelete: () => void;
  onClear: () => void;
  /** Повторить операцию для неудавшихся строк последнего прогона. */
  onRetryFailed: () => void;
}) {
  // Второй уровень панели раскрыт. Значения чип-групп приходят в `common`
  // (выводятся из выделения), поэтому сворачивание ничего не сбрасывает.
  const [moreOpen, setMoreOpen] = useState(false);

  return (
    <div className="fm-bulk">
      <div className="fm-bulk-count">
        <span className="fm-bulk-badge">{count}</span>
        <span>выбрано</span>
        {progress && (
          <span
            className="fm-bulk-progress muted"
            aria-live="polite"
          >
            {progress.done} из {progress.total}
          </span>
        )}
      </div>

      <div className="fm-bulk-controls">
        <div className="fm-bulk-group">
          <span className="fm-bulk-label">Сторона</span>
          {/* SidePicker с «Все» = «у выделенных разные стороны» — применение
              только по явному выбору стороны. */}
          <SidePicker<ModSide | "all">
            value={(common.side as ModSide | null) ?? "all"}
            allowAll
            disabled={busy}
            onChange={(s) => {
              if (s !== "all") onSide(s);
            }}
          />
        </div>

        <div className="fm-bulk-group">
          <span className="fm-bulk-label">Тип</span>
          <div className="seg">
            {KINDS.map((k) => (
              <button
                key={k}
                type="button"
                className={`seg-btn${common.kind === k ? " active" : ""}`}
                aria-pressed={common.kind === k}
                disabled={busy}
                onClick={() => onKind(k)}
              >
                {kindLabel(k)}
              </button>
            ))}
          </div>
        </div>

        <div className="fm-bulk-group">
          <span className="fm-bulk-label">Отключён</span>
          <div className="seg">
            <button
              type="button"
              className={`seg-btn${common.disabled ? " active" : ""}`}
              aria-pressed={common.disabled}
              disabled={busy}
              onClick={() => onDisabled(true)}
            >
              да
            </button>
            <button
              type="button"
              className={`seg-btn${!common.disabled ? " active" : ""}`}
              aria-pressed={!common.disabled}
              disabled={busy}
              onClick={() => onDisabled(false)}
            >
              нет
            </button>
          </div>
        </div>
      </div>

      {/* Кнопка открытия второго уровня — прямой ребёнок панели, вне
          .fm-bulk-controls: на мобильном ряд контролов прокручивается
          горизонтально, и триггер не должен уезжать за прокрутку.
          Hick's law: на первом уровне только счётчик, главные переключатели
          (Сторона/Тип/Отключён) и действия — остальное под «Ещё настройки». */}
      <button
        className="fm-bulk-more-btn"
        type="button"
        disabled={busy}
        aria-expanded={moreOpen}
        aria-controls="fm-bulk-more-panel"
        onClick={() => setMoreOpen((v) => !v)}
      >
        <IconSettings size={15} />
        Ещё настройки
        <IconChevronRight className="fm-bulk-more-chevron" size={14} />
      </button>

      <div className="fm-bulk-actions">
        <button className="secondary" disabled={busy} onClick={onMove}>
          <IconMove size={15} />
          В папку…
        </button>
        <button className="danger" disabled={busy} onClick={onDelete}>
          <IconTrash size={15} />
          Удалить
        </button>
        <button className="ghost" disabled={busy} onClick={onClear}>
          Снять
        </button>
      </div>

      {/* Второй уровень рендерится только раскрытым — свёрнутые чип-группы
          не попадают в tab-order; значения приходят из `common` (выделение),
          поэтому сворачивание ничего не сбрасывает. */}
      {moreOpen && (
        <div className="fm-bulk-more-panel">
          <div className="fm-bulk-group">
            <span className="fm-bulk-label">Опциональный</span>
            <div className="seg">
              <button
                type="button"
                className={`seg-btn${common.optional ? " active" : ""}`}
                aria-pressed={common.optional}
                disabled={busy}
                onClick={() => onOptional(true)}
              >
                да
              </button>
              <button
                type="button"
                className={`seg-btn${!common.optional ? " active" : ""}`}
                aria-pressed={!common.optional}
                disabled={busy}
                onClick={() => onOptional(false)}
              >
                нет
              </button>
            </div>
          </div>

          <div className="fm-bulk-group">
            <span className="fm-bulk-label">По умолч.</span>
            <div className="seg">
              <button
                type="button"
                className={`seg-btn${common.enabledByDefault ? " active" : ""}`}
                aria-pressed={common.enabledByDefault}
                disabled={busy}
                onClick={() => onEnabled(true)}
              >
                вкл
              </button>
              <button
                type="button"
                className={`seg-btn${!common.enabledByDefault ? " active" : ""}`}
                aria-pressed={!common.enabledByDefault}
                disabled={busy}
                onClick={() => onEnabled(false)}
              >
                выкл
              </button>
            </div>
          </div>

          <div className="fm-bulk-group">
            <span className="fm-bulk-label">Перезапись</span>
            <div className="seg">
              <button
                type="button"
                className={`seg-btn${common.overwrite ? " active" : ""}`}
                aria-pressed={common.overwrite}
                disabled={busy}
                onClick={() => onOverwrite(true)}
              >
                да
              </button>
              <button
                type="button"
                className={`seg-btn${!common.overwrite ? " active" : ""}`}
                aria-pressed={!common.overwrite}
                disabled={busy}
                onClick={() => onOverwrite(false)}
              >
                нет
              </button>
            </div>
          </div>

          {modProfiles.length > 0 && (
            <div className="fm-bulk-group">
              <span className="fm-bulk-label">Профили</span>
              <div className="fm-profile-chips">
                {modProfiles.map((p) => {
                  const on = selectedProfiles.has(p.key);
                  return (
                    <button
                      key={p.key}
                      type="button"
                      className={`fm-profile-chip${on ? " on" : ""}`}
                      disabled={busy}
                      aria-pressed={on}
                      title={on ? "Убрать выделенные файлы из профиля" : "Добавить выделенные файлы в профиль"}
                      onClick={() => onToggleProfile(p.key)}
                    >
                      <McText text={p.name} />
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Частичный сбой: выделены только неудавшиеся строки; список с
          серверными сообщениями и кнопка повтора (как «Повторить ошибки»
          в FileUpload). */}
      {failures && failures.length > 0 && !busy && (
        <div className="fm-bulk-failures" role="alert">
          <div className="fm-bulk-failures-head">
            <strong>Не удалось применить к {failures.length}</strong>
            <button
              type="button"
              className="secondary fm-bulk-retry"
              onClick={onRetryFailed}
            >
              Повторить для {failures.length} неудавш{pluralRu(failures.length, "егося", "ихся", "ихся")}
            </button>
          </div>
          <ul className="fm-bulk-failures-list">
            {failures.map((x) => (
              <li key={x.file.id}>
                <span className="mono" title={x.file.path}>{x.file.path}</span>
                <span className="fm-bulk-failure-msg">{x.error}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}

// Выпадающее меню «Создать»: файл по пути в .minecraft.
function NewMenu({
  onFile,
}: {
  onFile: () => void;
}) {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!open) return;
    function onDoc() {
      setOpen(false);
    }
    window.addEventListener("click", onDoc);
    return () => window.removeEventListener("click", onDoc);
  }, [open]);

  return (
    <div className="fm-newmenu" onClick={(e) => e.stopPropagation()}>
      <button
        className={`primary${open ? " active" : ""}`}
        onClick={() => setOpen((v) => !v)}
      >
        <IconPlus size={15} />
        Создать
      </button>
      {open && (
        <div className="fm-newmenu-pop">
          <button
            className="fm-newmenu-item"
            onClick={() => {
              setOpen(false);
              onFile();
            }}
          >
            <IconFile size={15} />
            Создать файл
          </button>
        </div>
      )}
    </div>
  );
}

// Модальный ввод строки (имя папки/файла).
function PromptDialog({
  title,
  label,
  placeholder,
  confirmText,
  hint,
  initialValue,
  onCancel,
  onSubmit,
}: {
  title: string;
  label: string;
  placeholder?: string;
  confirmText: string;
  hint?: string;
  initialValue?: string;
  onCancel: () => void;
  onSubmit: (value: string) => void | Promise<void>;
}) {
  const [value, setValue] = useState(initialValue ?? "");
  const [submitting, setSubmitting] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  useBodyScrollLock();

  // Введённое имя не выбрасываем молча: Escape и клик по подложке
  // идут через tryClose — общий dirty-guard с useConfirm (план 3.8/4.1;
  // window.confirm в iOS standalone-PWA не отображается вовсе).
  const tryClose = useDirtyGuard({
    isDirty: () => Boolean(value.trim()),
    isBusy: submitting,
    onClose: onCancel,
    body: "Введённое имя будет потеряно.",
  });
  useDialogFocus(dialogRef, () => void tryClose());

  // Асинхронный submit с busy-состоянием: быстрый двойной Enter/клик
  // не должен запустить второй запрос на создание.
  async function submit() {
    const v = value.trim();
    if (!v || submitting) return;
    setSubmitting(true);
    try {
      await onSubmit(v);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={() => void tryClose()}>
      <div
        ref={dialogRef}
        className="modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="fm-prompt-title"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <h3 id="fm-prompt-title">{title}</h3>
        <Field label={label} hint={hint}>
          {(control) => (
            <input
              id={control.id}
              aria-describedby={control.describedBy}
              className="fm-edit-input"
              value={value}
              placeholder={placeholder}
              onChange={(e) => setValue(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void submit();
              }}
            />
          )}
        </Field>
        <div className="modal-actions">
          <button onClick={() => void tryClose()} disabled={submitting}>
            Отмена
          </button>
          <button
            className="primary"
            onClick={() => void submit()}
            disabled={!value.trim() || submitting}
          >
            {submitting ? "…" : confirmText}
          </button>
        </div>
      </div>
    </div>
  );
}

const SelectAllRow = memo(function SelectAllRow({
  checked,
  count,
  onToggle,
}: {
  checked: boolean;
  count: number;
  onToggle: () => void;
}) {
  return (
    <label className="fm-selectall">
      <input type="checkbox" checked={checked} onChange={onToggle} />
      <span className="muted">
        {checked ? "Снять выделение" : `Выбрать все (${count})`}
      </span>
    </label>
  );
});

const FileRow = memo(function FileRow({
  file,
  selected,
  active,
  onToggle,
  onDelete,
  onEditProps,
  onEdit,
  onRename,
  onMove,
  onPreview,
  onOpenDir,
  modProfiles,
  filters,
  onFilterProfile,
}: {
  file: BuildFile;
  selected: boolean;
  active: boolean;
  onToggle: (e?: { shiftKey?: boolean }) => void;
  onDelete: () => void;
  onEditProps: () => void;
  onEdit: () => void;
  onRename?: () => void;
  onMove?: () => void;
  onPreview?: () => void;
  onOpenDir?: (dir: string) => void;
  modProfiles: ModProfile[];
  filters: FileFilters;
  onFilterProfile?: (key: string) => void;
}) {
  const editable = isEditable(file);
  const toast = useToast();
  const menu = useContextMenu();
  const [actionsOpen, setActionsOpen] = useState(false);

  /** Бейджи профилей файла (имена по ключам). */
  const profileBadges = file.profiles
    .map((k) => {
      const p = modProfiles.find((x) => x.key === k);
      return p ?? { key: k, name: k, description: null, sortOrder: 0 };
    })
    .sort((a, b) => a.sortOrder - b.sortOrder);

  async function copyFileField(value: string, label: string) {
    try {
      await navigator.clipboard.writeText(value);
      toast.success(`${label} скопировано`);
    } catch {
      toast.error(`Не удалось скопировать ${label.toLowerCase()}`);
    }
  }

  /** Правый клик: те же действия, что в kebab, плюс выделение/свойства. */
  function openRowMenu(e: React.MouseEvent) {
    // Если строка не выделена — правый клик выделяет её (как в проводниках).
    if (!selected) onToggle();
    menu(e, {
      title: baseName(file.path),
      items: [
        {
          label: "Открыть свойства",
          icon: <IconSettings size={15} />,
          onSelect: onEditProps,
        },
        ...(onPreview
          ? [{ label: "Быстрый просмотр", icon: <IconEye size={15} />, onSelect: onPreview }]
          : []),
        ...(onRename
          ? [{ label: "Переименовать / переместить", icon: <IconMove size={15} />, onSelect: onRename }]
          : []),
        ...(onMove
          ? [{ label: "Перенести в папку…", icon: <IconMove size={15} />, onSelect: onMove }]
          : []),
        ...(editable
          ? [
              {
                label: "Редактировать текст",
                icon: <IconPencil size={15} />,
                onSelect: onEdit,
              },
            ]
          : []),
        "-",
        {
          label: "Скопировать путь",
          icon: <IconCopy size={15} />,
          hint: `${file.path.length > 22 ? "" : file.path}`,
          onSelect: () => void copyFileField(file.path, "Путь"),
        },
        {
          label: "Скопировать SHA-1",
          onSelect: () => void copyFileField(file.sha1, "SHA-1"),
        },
        {
          label: "Скопировать ссылку",
          icon: <IconDownload size={15} />,
          onSelect: () =>
            void copyFileField(publicUrl(`/files/${file.sha1}`), "Ссылка"),
        },
        ...(parentDir(file.path) && onOpenDir
          ? [
              {
                label: "Открыть папку файла",
                icon: <IconFolder size={15} />,
                onSelect: () => onOpenDir(parentDir(file.path)!),
              },
            ]
          : []),
        "-",
        {
          label: "Удалить",
          icon: <IconTrash size={15} />,
          danger: true,
          onSelect: onDelete,
        },
      ],
    });
  }

  return (
    <div
      className={`fm-row file${active ? " editing" : ""}${
        selected ? " selected" : ""
      }${file.disabled ? " fm-row--disabled" : ""}`}
      onContextMenu={(e) => openRowMenu(e)}
    >
      <label className="fm-check">
        {/* Управление через onClick (shift-выделение), поэтому readOnly: иначе React ругается на checked без onChange. */}
        <input
          type="checkbox"
          checked={selected}
          readOnly
          aria-label={`Выбрать ${baseName(file.path)}`}
          onClick={(e) => {
            e.stopPropagation();
            onToggle({ shiftKey: e.shiftKey });
          }}
        />
      </label>
      <div className="fm-main static">
        <IconFile size={15} className="fm-icon file" />
        <div className="fm-file-text">
          <div className="fm-file-headline">
            <button type="button" className="fm-name" title={file.path} onClick={onEditProps}>
              {baseName(file.path)}
            </button>
            <span className="fm-size num">{formatSize(file.sizeBytes)}</span>
            {/* Overflow-контрол живёт в строке заголовка: на мобилке
                раскрывает полосу действий под именем, на десктопе скрыт. */}
            <button
              type="button"
              className="mobile-more"
              aria-label={`Действия для ${baseName(file.path)}`}
              aria-expanded={actionsOpen}
              onClick={() => setActionsOpen((open) => !open)}
            >
              <span aria-hidden="true">•••</span>
            </button>
          </div>
          <div className="fm-file-subline">
            <span className={`tag kind-${file.kind}`}>{kindLabel(file.kind)}</span>
            <span className="fm-meta muted">{sideLabel(file.side)}</span>
            {file.optional && (
              <span
                className={`tag tag--optional${file.enabledByDefault ? " tag--optional-on" : ""}`}
                title={
                  file.enabledByDefault
                    ? "Опциональный мод: включён у новых игроков по умолчанию"
                    : "Опциональный мод: выключен по умолчанию, игрок включает сам"
                }
              >
                опц. {file.enabledByDefault ? "вкл" : "выкл"}
              </span>
            )}
            {file.disabled && <span className="tag tag--disabled">откл.</span>}
            {!file.overwrite && (
              <span className="tag" title="Не перезаписывать при обновлении (пропускается, если файл уже существует)">
                без перезаписи
              </span>
            )}
            {profileBadges.map((p) => (
              <button
                key={p.key}
                type="button"
                className={`tag tag--profile${filters.profile === p.key ? " active" : ""}`}
                title={`Фильтр: профиль ${p.name}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onFilterProfile?.(p.key);
                }}
              >
                <McText text={p.name} />
              </button>
            ))}
            {onOpenDir && parentDir(file.path) && (
              <button
                className="fm-path-link muted"
                onClick={() => onOpenDir(parentDir(file.path))}
                title="Открыть папку"
              >
                {parentDir(file.path)}/
              </button>
            )}
            <span className="mono muted fm-sha" title={file.sha1}>
              {shortSha(file.sha1)}
            </span>
          </div>
          {(file.displayName || file.description) && (
            <div className="fm-file-note muted">
              {file.displayName && <span>{file.displayName}</span>}
              {file.description && <span title={file.description}>{file.description}</span>}
            </div>
          )}
        </div>
      </div>
      <div className={`fm-actions${actionsOpen ? " open" : ""}`} aria-label={`Действия для ${baseName(file.path)}`}>
        <button
          className={`icon-only${editable ? "" : " fm-action--disabled"}`}
          aria-label={editable ? "Редактировать текст" : "Нельзя редактировать текстовые файлы"}
          title={editable ? undefined : "Нельзя редактировать текстовые файлы"}
          disabled={!editable}
          onClick={onEdit}
        >
          <IconPencil size={15} />
        </button>
        <button
          className={`icon-only fm-props-btn${active ? " active" : ""}`}
          aria-label="Свойства файла"
          onClick={onEditProps}
        >
          <IconSettings size={15} />
        </button>
        <button
          className="icon-only fm-rename-btn"
          aria-label="Переименовать или переместить файл"
          title="Переименовать / переместить"
          onClick={onRename}
        >
          <IconMove size={15} />
        </button>
        <span className="fm-actions-secondary">
          {/* Одна кнопка копирования с меню (путь/SHA-1/ссылка) вместо трёх
              неразличимых иконок: смысл действия виден в пунктах меню. */}
          <button
            className="icon-only"
            title="Скопировать (путь, SHA-1 или ссылку)"
            aria-label="Скопировать (путь, SHA-1 или ссылку)"
            aria-haspopup="menu"
            onClick={(e) =>
              menu(e, {
                title: baseName(file.path),
                items: [
                  {
                    label: "Путь",
                    icon: <IconCopy size={15} />,
                    onSelect: () => void copyFileField(file.path, "Путь"),
                  },
                  {
                    label: "SHA-1",
                    icon: <IconCopy size={15} />,
                    onSelect: () => void copyFileField(file.sha1, "SHA-1"),
                  },
                  {
                    label: "Ссылка на файл",
                    icon: <IconDownload size={15} />,
                    onSelect: () =>
                      void copyFileField(
                        publicUrl(`/files/${file.sha1}`),
                        "Ссылка на файл",
                      ),
                  },
                ],
              })
            }
          >
            <IconCopy size={15} />
          </button>
          <a
            className="icon-only"
            href={`/files/${file.sha1}`}
            download={baseName(file.path)}
            aria-label="Скачать"
            title="Скачать"
          >
            <IconDownload size={15} />
          </a>
        </span>
        <button
          className="danger icon-only"
          aria-label="Удалить файл"
          onClick={onDelete}
        >
          <IconTrash size={15} />
        </button>
      </div>
    </div>
  );
});

// Диалог управления профилями модов сборки: пресеты вроде
// «Производительность»/«Качество», которые игрок переключает в лаунчере.
// Профили не создают вторых подсборок — файлы одной сборки помечаются
// принадлежностью, а пустой список = «общий» (есть во всех).
function ModProfilesDialog({
  buildId,
  profiles,
  files,
  onClose,
  onChanged,
}: {
  buildId: number;
  profiles: ModProfile[];
  files: BuildFile[];
  onClose: () => void;
  onChanged: () => void;
}) {
  const toast = useToast();
  const confirm = useConfirm();
  useBodyScrollLock();

  const [key, setKey] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [busy, setBusy] = useState(false);
  // Редактируемый профиль: форма становится upsert этого профиля.
  const [editingProfile, setEditingProfile] = useState<ModProfile | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);

  // Черновик формы не теряем молча: Escape и клик по подложке — через
  // общий dirty-guard (useConfirm вместо window.confirm — план 4.1;
  // в iOS standalone-PWA нативный confirm не отображается).
  // Правка существующего профиля не считается черновиком: escape из
  // неё просто сбрасывает форму к пустой, как «Отменить правку».
  const draftDirty = () =>
    !editingProfile && Boolean(key.trim() || name.trim() || description.trim());

  const tryClose = useDirtyGuard({
    isDirty: draftDirty,
    isBusy: busy,
    onClose: () => {
      if (editingProfile) {
        setEditingProfile(null);
        setKey("");
        setName("");
        setDescription("");
        return;
      }
      onClose();
    },
    title: "Есть несохранённые изменения",
    body: "Черновик профиля не сохранён. Закрыть?",
  });
  useDialogFocus(dialogRef, () => void tryClose());

  /** Сколько файлов помечено профилем. */
  const members = (k: string): number =>
    files.filter((f) => f.profiles.includes(k)).length;

  const freeKey = key.trim().toLowerCase();
  const keyTaken = profiles.some((p) => p.key === freeKey && p.key !== editingProfile?.key);
  const keyBad = freeKey.length > 0 && !/^[a-z0-9-]+$/.test(freeKey);
  const keyHint = keyBad
    ? "Ключ — только латиница, цифры и дефис"
    : keyTaken
      ? "Профиль с таким ключом уже есть"
      : null;
  const canSave =
    !busy && freeKey.length > 0 && !keyBad && !keyTaken && name.trim().length > 0;

  async function save() {
    if (!canSave) return;
    setBusy(true);
    try {
      await api.upsertModProfile(buildId, {
        key: freeKey,
        name: name.trim(),
        description: description.trim() || undefined,
        sortOrder: editingProfile?.sortOrder ?? profiles.length,
      });
      toast.success("Профиль сохранён");
      setKey("");
      setName("");
      setDescription("");
      setEditingProfile(null);
      onChanged();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось сохранить профиль");
    } finally {
      setBusy(false);
    }
  }

  /** Загрузить профиль в форму для правки (ключ блокируем — это identity). */
  function startEdit(p: ModProfile) {
    setEditingProfile(p);
    setKey(p.key);
    setName(p.name);
    setDescription(p.description ?? "");
  }

  async function remove(p: ModProfile) {
    const ok = await confirm({
      title: `Удалить профиль «${p.name}»?`,
      body: `Файлы не удалятся — они станут «общими» (${members(p.key)} шт.). Игроки увидят их во всех наборах.`,
      confirmText: "Удалить",
      danger: true,
    });
    if (!ok) return;
    setBusy(true);
    try {
      await api.deleteModProfile(buildId, p.key);
      onChanged();
    } catch (err) {
      toast.error(err instanceof ApiError ? err.message : "Не удалось удалить профиль");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop" onClick={() => void tryClose()}>
      <div
        ref={dialogRef}
        className="modal modal-wide fm-profiles-modal"
        role="dialog"
        aria-modal="true"
        aria-label="Профили модов"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <h3>Профили модов</h3>
        <p className="muted fm-profiles-sub">
          Наборы опциональных модов, которые игрок переключает в лаунчере
        </p>
        <div className="fm-profiles-list">
          {profiles.length === 0 && (
            <p className="muted fm-profiles-empty">
              Профилей пока нет. Создайте, например, «performance» — и помечайте
              лёгкие моды; «quality» — для графических.
            </p>
          )}

          {profiles.map((p) => (
            <div className="fm-profile-row" key={p.key}>
              <div className="fm-profile-row__text">
                <strong><McText text={p.name} /></strong>
                <span className="muted">
                  {p.key} · {members(p.key)}{" "}
                  {pluralRu(members(p.key), "файл", "файла", "файлов")}
                </span>
                {p.description && <span className="muted"><McText text={p.description} /></span>}
              </div>
              <div className="fm-profile-row__actions">
                <button
                  className="icon-only"
                  title={`Переименовать/править ${p.name}`}
                  aria-label={`Переименовать профиль «${p.name}»`}
                  disabled={busy}
                  onClick={() => startEdit(p)}
                >
                  <IconPencil size={15} />
                </button>
                <button
                  className="danger icon-only"
                  title={`Удалить профиль ${p.name}`}
                  aria-label={`Удалить профиль «${p.name}»`}
                  disabled={busy}
                  onClick={() => void remove(p)}
                >
                  <IconTrash size={15} />
                </button>
              </div>
            </div>
          ))}

          <div className="fm-profile-new">
            <strong>{editingProfile ? `Правка «${editingProfile.name}»` : "Новый профиль"}</strong>
            <Field
              label="Ключ"
              hint={editingProfile ? "Ключ нельзя менять: по нему файлы помечены профилем" : "латиница, цифры и дефис, напр. performance"}
              error={keyHint}
            >
              {(control) => (
                <input
                  id={control.id}
                  aria-describedby={control.describedBy}
                  aria-invalid={control.invalid || undefined}
                  className="fm-edit-input"
                  placeholder="ключ (латиницей), напр. performance"
                  value={key}
                  disabled={editingProfile !== null}
                  title={editingProfile ? "Ключ нельзя менять: по нему файлы помечены профилем" : undefined}
                  onChange={(e) => setKey(e.target.value)}
                />
              )}
            </Field>
            <Field label="Название">
              {(control) => (
                <input
                  id={control.id}
                  aria-describedby={control.describedBy}
                  className="fm-edit-input"
                  placeholder="Название, напр. Производительность"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              )}
            </Field>
            <Field label="Описание">
              {(control) => (
                <input
                  id={control.id}
                  aria-describedby={control.describedBy}
                  className="fm-edit-input"
                  placeholder="Описание (необязательно)"
                  value={description}
                  onChange={(e) => setDescription(e.target.value)}
                />
              )}
            </Field>
            <div className="fm-profile-new__buttons">
              {editingProfile && (
                <button
                  className="secondary"
                  disabled={busy}
                  onClick={() => {
                    setEditingProfile(null);
                    setKey("");
                    setName("");
                    setDescription("");
                  }}
                >
                  Отменить правку
                </button>
              )}
              <button
                className="primary"
                disabled={!canSave}
                onClick={() => void save()}
              >
                <IconPlus size={14} />{" "}
                {editingProfile ? "Сохранить" : "Добавить профиль"}
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

// Модальное окно свойств файла: новый дизайн с крупным заголовком и
// чётко разделёнными секциями.
function FileSettingsDrawer({
  file,
  profiles,
  onClose,
  onSave,
}: {
  file: BuildFile;
  profiles: ModProfile[];
  onClose: () => void;
  onSave: (patch: Partial<BuildFile>) => Promise<void>;
}) {
  const toast = useToast();
  const [side, setSide] = useState(file.side);
  const [kind, setKind] = useState(file.kind);
  const [optional, setOptional] = useState(file.optional);
  const [enabledByDefault, setEnabledByDefault] = useState(
    file.enabledByDefault,
  );
  const [overwrite, setOverwrite] = useState(file.overwrite);
  const [disabled, setDisabled] = useState(file.disabled);
  const [modId, setModId] = useState(file.modId ?? "");
  const [displayName, setDisplayName] = useState(file.displayName ?? "");
  const [description, setDescription] = useState(file.description ?? "");
  // Выбранные профили файла (только существующие ключи).
  const [profileKeys, setProfileKeys] = useState<string[]>(file.profiles);
  const [saving, setSaving] = useState(false);

  useBodyScrollLock();

  // При выборе другого файла подставляем его значения.
  useEffect(() => {
    setSide(file.side);
    setKind(file.kind);
    setOptional(file.optional);
    setEnabledByDefault(file.enabledByDefault);
    setOverwrite(file.overwrite);
    setDisabled(file.disabled);
    setModId(file.modId ?? "");
    setDisplayName(file.displayName ?? "");
    setDescription(file.description ?? "");
    setProfileKeys(file.profiles);
  }, [file]);

  // Сортированные копии для честного сравнения списков профилей.
  const profilesDiffers =
    [...profileKeys].sort().join("\u0000") !== [...file.profiles].sort().join("\u0000");

  // Dirty относительно исходного файла (в форме — нормализованные значения,
  // как в save()). Хук читает его на момент закрытия, а не из замыкания.
  const dirty =
    side !== file.side ||
    kind !== file.kind ||
    optional !== file.optional ||
    enabledByDefault !== file.enabledByDefault ||
    overwrite !== file.overwrite ||
    disabled !== file.disabled ||
    (optional ? modId.trim() || null : null) !== (file.modId ?? null) ||
    (displayName.trim() || null) !== (file.displayName ?? null) ||
    (description.trim() || null) !== (file.description ?? null) ||
    profilesDiffers;

  const tryClose = useDirtyGuard({
    isDirty: dirty,
    isBusy: saving,
    onClose,
    body: "Закрыть свойства файла без сохранения?",
  });

  const drawerRef = useRef<HTMLElement>(null);
  useDialogFocus(drawerRef, () => void tryClose());

  async function save() {
    setSaving(true);
    try {
      await onSave({
        side,
        kind,
        optional,
        enabledByDefault,
        overwrite,
        disabled,
        modId: optional ? modId.trim() || null : null,
        displayName: displayName.trim() || null,
        description: description.trim() || null,
        profiles: profileKeys,
      });
      onClose();
    } catch (err) {
      toast.error(
        err instanceof ApiError ? err.message : "Не удалось сохранить",
      );
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="fm-drawer-backdrop" onClick={() => void tryClose()}>
      <aside
        ref={drawerRef}
        className="fm-drawer fm-properties-sheet"
        role="dialog"
        aria-modal="true"
        aria-label="Свойства файла"
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
      >
        <header className="fm-drawer-head fm-drawer-head--hero">
          <div className="fm-drawer-hero-info">
            <span className="fm-file-avatar fm-file-avatar--lg"><IconFile size={22} /></span>
            <div className="fm-drawer-hero-text">
              <span className="fm-drawer-eyebrow muted">Свойства файла</span>
              <strong className="fm-drawer-hero-name" title={file.path}>{baseName(file.path)}</strong>
              <span className="fm-drawer-hero-path muted" title={file.path}>{file.path}</span>
              <span className="fm-drawer-hero-meta muted">{formatSize(file.sizeBytes)} · {shortSha(file.sha1)}</span>
            </div>
          </div>
          <button className="icon-only" aria-label="Закрыть" onClick={() => void tryClose()}>
            <IconClose size={16} />
          </button>
        </header>

        <div className="fm-drawer-body fm-drawer-body--props">
          <section className="fm-properties-section">
            <div className="fm-properties-section-head">
              <strong>Доставка</strong>
              <span className="muted">куда и как отдавать файл</span>
            </div>

            <div className="fm-drawer-field">
              <span className="fm-edit-label muted">Сторона</span>
              <SidePicker<ModSide>
                value={side as ModSide}
                onChange={setSide}
              />
            </div>

            <div className="fm-drawer-field">
              <span className="fm-edit-label muted">Тип</span>
              <div className="seg">
                {KINDS.map((k) => (
                  <button
                    key={k}
                    type="button"
                    className={`seg-btn${kind === k ? " active" : ""}`}
                    aria-pressed={kind === k}
                    onClick={() => setKind(k)}
                  >
                    {kindLabel(k)}
                  </button>
                ))}
              </div>
            </div>

            <label className="fm-edit-check">
              <input
                type="checkbox"
                checked={overwrite}
                onChange={(e) => setOverwrite(e.target.checked)}
              />
              <span>Перезаписывать при обновлении</span>
            </label>
          </section>

          <section className="fm-properties-section">
            <div className="fm-properties-section-head">
              <strong>Опциональность</strong>
              <span className="muted">выбор игрока в лаунчере</span>
            </div>

            <label className="fm-edit-check">
              <input
                type="checkbox"
                checked={optional}
                onChange={(e) => {
                  const v = e.target.checked;
                  setOptional(v);
                  if (v && !modId.trim()) setModId(slugifyModId(file.path));
                }}
              />
              <span>Опциональный мод</span>
            </label>

            {optional && (
              <>
                <label className="fm-edit-check">
                  <input
                    type="checkbox"
                    checked={enabledByDefault}
                    onChange={(e) => setEnabledByDefault(e.target.checked)}
                  />
                  <span>Включён по умолчанию</span>
                </label>

                <div className="fm-drawer-field">
                  <span
                    className="fm-edit-label muted"
                    title="Стабильный идентификатор мода. По нему лаунчер запоминает выбор игрока — выбор не сбросится при обновлении/переименовании файла. Обычно modid или slug."
                  >
                    modId
                  </span>
                  <input
                    className="fm-edit-input"
                    placeholder="напр. sodium"
                    value={modId}
                    onChange={(e) => setModId(e.target.value)}
                  />
                  <span className="fm-edit-hint muted">
                    Идентификатор для сохранения выбора игрока. Автозаполняется из имени файла.
                  </span>
                </div>

                {profiles.length > 0 && (
                  <div className="fm-drawer-field">
                    <span className="fm-edit-label muted">Профили</span>
                    <div className="fm-profile-chips">
                      {profiles.map((p) => {
                        const on = profileKeys.includes(p.key);
                        return (
                          <button
                            type="button"
                            key={p.key}
                            className={`fm-profile-chip${on ? " on" : ""}`}
                            aria-pressed={on}
                            title={p.description ?? undefined}
                            onClick={() =>
                              setProfileKeys((prev) =>
                                prev.includes(p.key)
                                  ? prev.filter((k) => k !== p.key)
                                  : [...prev, p.key],
                              )
                            }
                          >
                            <McText text={p.name} />
                          </button>
                        );
                      })}
                    </div>
                    <span className="fm-edit-hint muted">
                      Мод включается вместе с профилем. Пусто = общий, есть во всех профилях.
                    </span>
                  </div>
                )}
              </>
            )}
          </section>

          <section className="fm-properties-section fm-properties-section--wide">
            <div className="fm-properties-section-head">
              <strong>Витрина</strong>
              <span className="muted">
                отображается в лаунчере
                {optional && " · особенно важно для опциональных модов"}
              </span>
            </div>

            <label className="fm-edit-check">
              <input
                type="checkbox"
                checked={disabled}
                onChange={(e) => setDisabled(e.target.checked)}
              />
              <span>Отключён (не отдаётся клиенту)</span>
            </label>

            <div className="fm-drawer-field">
              <span className="fm-edit-label muted">Отображаемое имя</span>
              <input
                className="fm-edit-input"
                placeholder="Имя мода для показа игроку"
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
              />
              <span className="fm-edit-hint muted">
                Если пусто, лаунчер попробует имя из metadata jar, затем имя файла.
              </span>
            </div>

            <div className="fm-drawer-field">
              <span className="fm-edit-label muted">Описание</span>
              <textarea
                className="fm-edit-input fm-edit-textarea"
                placeholder="Короткое описание для списка модов в лаунчере"
                rows={3}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
              />
              <span className="fm-edit-hint muted">
                Показывается под именем мода. Если пусто — из metadata jar или не показывается.
              </span>
            </div>
          </section>
        </div>

        {/* Предпросмотр diff до сохранения: что уйдёт в манифест. */}
        {(() => {
          const fmtBool = (v: boolean) => (v ? "да" : "нет");
          const changes: { label: string; from: string; to: string }[] = [];
          if (side !== file.side)
            changes.push({ label: "Сторона", from: sideLabel(file.side), to: sideLabel(side) });
          if (kind !== file.kind)
            changes.push({ label: "Тип", from: kindLabel(file.kind), to: kindLabel(kind) });
          if (optional !== file.optional)
            changes.push({ label: "Опциональный", from: fmtBool(file.optional), to: fmtBool(optional) });
          if (optional && enabledByDefault !== file.enabledByDefault)
            changes.push({ label: "Вкл. по умолчанию", from: fmtBool(file.enabledByDefault), to: fmtBool(enabledByDefault) });
          if (overwrite !== file.overwrite)
            changes.push({ label: "Перезапись", from: fmtBool(file.overwrite), to: fmtBool(overwrite) });
          if (disabled !== file.disabled)
            changes.push({ label: "Отключён", from: fmtBool(file.disabled), to: fmtBool(disabled) });
          if ((optional ? modId.trim() || null : null) !== (file.modId ?? null))
            changes.push({ label: "modId", from: file.modId ?? "—", to: modId.trim() || "—" });
          if ((displayName.trim() || null) !== (file.displayName ?? null))
            changes.push({ label: "Отображаемое имя", from: file.displayName ?? "—", to: displayName.trim() || "—" });
          if ((description.trim() || null) !== (file.description ?? null))
            changes.push({ label: "Описание", from: file.description ?? "—", to: description.trim() || "—" });
          if (profilesDiffers)
            changes.push({ label: "Профили", from: file.profiles.join(", ") || "—", to: profileKeys.join(", ") || "—" });
          if (changes.length === 0) return null;
          return (
            <div className="fm-diff fm-diff--drawer">
              <strong className="fm-diff-title">Что изменится в манифесте</strong>
              <ul className="fm-diff-list">
                {changes.map((c) => (
                  <li key={c.label} className="fm-diff-chg">
                    <span className="fm-diff-sign">~</span>
                    <span className="fm-diff-path">
                      {c.label}: {c.from} → <strong>{c.to}</strong>
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          );
        })()}

        <footer className="fm-drawer-foot">
          <button className="ghost" onClick={() => void tryClose()} disabled={saving}>
            Отмена
          </button>
          <button className="primary" onClick={save} disabled={saving}>
            {saving ? "…" : "Сохранить"}
          </button>
        </footer>
      </aside>
    </div>
  );
}

/** Быстрый перенос выделенных файлов в существующую или новую папку. */
function MoveDialog({
  files,
  folders,
  onCancel,
  onSubmit,
}: {
  files: BuildFile[];
  folders: string[];
  onCancel: () => void;
  onSubmit: (dir: string) => void | Promise<void>;
}) {
  const [dir, setDir] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const dialogRef = useRef<HTMLDivElement>(null);
  useBodyScrollLock();
  const tryClose = useDirtyGuard({
    isDirty: () => Boolean(dir.trim()),
    isBusy: submitting,
    onClose: onCancel,
    body: "Выбранная папка будет потеряна.",
  });
  useDialogFocus(dialogRef, () => void tryClose());

  async function submit() {
    if (submitting) return;
    const error = dir.trim() ? validateMinecraftPath(`${dir.trim()}/x`) : null;
    if (error) return;
    setSubmitting(true);
    try { await onSubmit(dir.trim()); } finally { setSubmitting(false); }
  }

  return (
    <div className="modal-backdrop" onClick={() => void tryClose()}>
      <div ref={dialogRef} className="modal" role="dialog" aria-modal="true" aria-labelledby="fm-move-title" tabIndex={-1} onClick={(e) => e.stopPropagation()}>
        <h3 id="fm-move-title">Перенести {pluralRu(files.length, "файл", "файла", "файлов")}</h3>
        <p className="muted">Выберите папку или введите путь новой папки.</p>
        <Field label="Папка назначения">
          {(control) => (
            <input id={control.id} aria-describedby={control.describedBy} className="fm-edit-input" list="fm-folders" value={dir} placeholder="напр. config/subdir" autoFocus onChange={(e) => setDir(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") void submit(); }} />
          )}
        </Field>
        <datalist id="fm-folders">{folders.map((folder) => <option key={folder} value={folder} />)}</datalist>
        <div className="modal-actions">
          <button onClick={() => void tryClose()} disabled={submitting}>Отмена</button>
          <button className="primary" onClick={() => void submit()} disabled={submitting}>{submitting ? "…" : "Перенести"}</button>
        </div>
      </div>
    </div>
  );
}

/** Быстрый просмотр текстовых файлов без открытия полноценного редактора. */
function FilePreviewDialog({ file, onClose }: { file: BuildFile; onClose: () => void }) {
  const [content, setContent] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  useBodyScrollLock();
  useDialogFocus(dialogRef, onClose);

  useEffect(() => {
    let alive = true;
    setContent(null);
    setError(null);
    if (!isEditable(file)) {
      setError("Быстрый просмотр доступен для текстовых файлов до 1 МБ.");
      return () => { alive = false; };
    }
    api.getFileContent(file.sha1)
      .then((text) => { if (alive) setContent(text.slice(0, 32_000)); })
      .catch((err) => { if (alive) setError(err instanceof ApiError ? err.message : "Не удалось загрузить файл"); });
    return () => { alive = false; };
  }, [file]);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div ref={dialogRef} className="modal modal-wide fm-preview-modal" role="dialog" aria-modal="true" aria-labelledby="fm-preview-title" tabIndex={-1} onClick={(e) => e.stopPropagation()}>
        <div className="fm-preview-head">
          <h3 id="fm-preview-title">{baseName(file.path)}</h3>
          <button className="icon-only" aria-label="Закрыть просмотр" onClick={onClose}><IconClose size={16} /></button>
        </div>
        <p className="muted fm-preview-path">{file.path}</p>
        {error ? <p className="fm-preview-error">{error}</p> : content === null ? <p className="muted">Загрузка…</p> : (
          <pre className="fm-preview-code">{content}{file.sizeBytes > 32_000 ? "\n\n…показаны первые 32 000 символов" : ""}</pre>
        )}
      </div>
    </div>
  );
}
