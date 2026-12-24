import { invoke } from '@tauri-apps/api/core';
import { queueDocumentPicker } from '$lib/utils/native-dialog';
import type { FileEntry, FilePreview } from '$lib/stores/files-store';

// Per-webview only. Never put bearer credentials into persisted tab/KB state.
const files = new Map<string, string>();
const folders = new Map<string, string>();

type Mode = 'open' | 'folder' | 'markdown' | 'typst';
interface Selection { path: string; token: string | null }

export async function pickDocument(mode: Mode, suggested?: string) {
  const result = await queueDocumentPicker(() => invoke<Selection | null>('pick_document', { mode, suggested }));
  if (!result) return null;
  const grants = mode === 'folder' ? folders : files;
  if (result.token) grants.set(result.path, result.token);
  else grants.delete(result.path);
  return result.path;
}

function credential(path: string) {
  const exact = files.get(path);
  if (exact) return exact;
  // Paths are returned verbatim by Rust. Native code always checks containment.
  for (const [root, token] of folders) {
    if (path.startsWith(root + '/') || path.startsWith(root + '\\')) return token;
  }
}

export const isSessionDocument = (path: string) => !!credential(path);
export const isSessionFolder = (path: string) => folders.has(path);

export function transferDocument(path: string | null) {
  const token = path && credential(path);
  return token ? invoke<string>('document_transfer', { path, token }) : null;
}

export function acceptDocument(path: string | null, token?: string | null) {
  if (path && token) files.set(path, token);
}

export function readDocument(path: string) {
  const token = credential(path);
  return token ? invoke<string>('document_read', { path, token }) : invoke<string>('read_file', { path });
}

export function writeDocumentText(path: string, content: string) {
  const token = credential(path);
  return token ? invoke<void>('document_write', { path, content, token }) : invoke<void>('write_file', { path, content });
}

export function documentTimes(paths: string[]) {
  const tokens: Record<string, string> = {};
  for (const path of paths) {
    const token = credential(path);
    if (token) tokens[path] = token;
  }
  return Object.keys(tokens).length
    ? invoke<[string, number][]>('document_mtimes', { paths, tokens })
    : invoke<[string, number][]>('get_files_mtime', { paths });
}

export function documentTree(path: string, allFiles: boolean) {
  const token = folders.get(path);
  return token ? invoke<FileEntry[]>('document_tree', { path, token, depth: 3 })
    : invoke<FileEntry[]>('read_dir_recursive', { path, depth: 3, allFiles });
}

export function documentPreviews(path: string | null, paths: string[]) {
  const token = path && folders.get(path);
  return token ? invoke<FilePreview[]>('document_previews', { paths, token })
    : invoke<FilePreview[]>('read_file_previews', { paths, maxChars: 100 });
}
