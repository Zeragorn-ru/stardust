import type { BuildFile } from "./types";
import { baseName } from "./format";

export type FileSortKey = "path" | "size" | "kind" | "status";
export type SortDirection = "asc" | "desc";

export interface FolderEntry {
  name: string;
  path: string;
  fileCount: number;
  totalSize: number;
}

export interface TreeNode extends FolderEntry {
  files: BuildFile[];
  children: TreeNode[];
}

/** Строит дерево каталогов из плоского списка путей и считает агрегаты. */
export function buildTree(files: BuildFile[]): TreeNode[] {
  const root: TreeNode = {
    name: "",
    path: "",
    fileCount: 0,
    totalSize: 0,
    files: [],
    children: [],
  };

  for (const file of files) {
    const parts = file.path.split("/");
    let node = root;
    for (let i = 0; i < parts.length - 1; i++) {
      let child = node.children.find((c) => c.name === parts[i]);
      if (!child) {
        child = {
          name: parts[i],
          path: parts.slice(0, i + 1).join("/"),
          fileCount: 0,
          totalSize: 0,
          files: [],
          children: [],
        };
        node.children.push(child);
      }
      node = child;
    }
    node.files.push(file);
  }

  function finish(node: TreeNode): number {
    node.children.sort((a, b) => a.name.localeCompare(b.name));
    node.files.sort((a, b) => baseName(a.path).localeCompare(baseName(b.path)));
    node.fileCount =
      node.files.length + node.children.reduce((sum, child) => sum + finish(child), 0);
    node.totalSize =
      node.files.reduce((sum, file) => sum + file.sizeBytes, 0) +
      node.children.reduce((sum, child) => sum + child.totalSize, 0);
    return node.fileCount;
  }

  finish(root);
  return root.children;
}

/** Все id файлов поддерева — для выделения папки целиком. */
export function collectTreeIds(node: TreeNode): number[] {
  const ids = node.files.map((file) => file.id);
  for (const child of node.children) ids.push(...collectTreeIds(child));
  return ids;
}

/** Пути всех папок сборки (включая вложенные), без пустого корня. */
export function collectFolderPaths(files: BuildFile[]): string[] {
  const dirs = new Set<string>();
  for (const file of files) {
    const parts = file.path.split("/");
    for (let i = 1; i < parts.length; i++) dirs.add(parts.slice(0, i).join("/"));
  }
  return [...dirs].sort((a, b) => a.localeCompare(b));
}

/** Сортировка списка файлов по выбранному ключу и направлению. */
export function sortFiles(
  files: BuildFile[],
  key: FileSortKey,
  direction: SortDirection,
): BuildFile[] {
  const dir = direction === "asc" ? 1 : -1;
  return [...files].sort((a, b) => {
    let result = 0;
    if (key === "size") result = a.sizeBytes - b.sizeBytes;
    else if (key === "kind") result = a.kind.localeCompare(b.kind) || a.path.localeCompare(b.path);
    else if (key === "status") {
      result =
        Number(a.disabled) - Number(b.disabled) ||
        Number(a.optional) - Number(b.optional) ||
        a.path.localeCompare(b.path);
    } else result = a.path.localeCompare(b.path);
    return result === 0 ? a.id - b.id : result * dir;
  });
}

export function dirname(path: string): string {
  const index = path.lastIndexOf("/");
  return index === -1 ? "" : path.slice(0, index);
}

export function validateMinecraftPath(path: string): string | null {
  const value = path.trim();
  if (!value) return "Путь не может быть пустым";
  if (value.startsWith("/") || value.includes("\\")) return "Недопустимый путь";
  const normalized = value.replace(/\/+/g, "/").replace(/\/$/, "");
  if (normalized.split("/").some((part) => !part || part === "." || part === "..")) {
    return "Путь не должен выходить за пределы .minecraft";
  }
  if (normalized.length > 240) return "Слишком длинный путь";
  return null;
}
