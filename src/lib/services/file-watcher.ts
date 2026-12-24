import { watch, type UnwatchFn } from '@tauri-apps/plugin-fs';
import { documentTree } from './document-access';
import { filesStore } from '$lib/stores/files-store';

let unwatchFn: UnwatchFn | null = null;
let debounceTimer: ReturnType<typeof setTimeout> | null = null;
let currentWatchPath: string | null = null;

export async function refreshFileTree(folderPath: string) {
  try {
    const allFiles = filesStore.getState().sidebarViewMode === 'tree';
    const tree = await documentTree(folderPath, allFiles);
    if (filesStore.getState().openFolderPath !== folderPath) return;
    filesStore.setFileTree(tree);
  } catch {
    // Folder may have been deleted — ignore
  }
}

export async function startWatching(folderPath: string): Promise<void> {
  // Stop any existing watcher first
  await stopWatching();

  currentWatchPath = folderPath;

  try {
    unwatchFn = await watch(folderPath, () => {
      // Debounce: coalesce rapid file system events
      if (debounceTimer) clearTimeout(debounceTimer);
      debounceTimer = setTimeout(() => {
        if (currentWatchPath) {
          refreshFileTree(currentWatchPath);
        }
      }, 500);
    }, { recursive: true });
  } catch {
    // watch() may fail if path doesn't exist or permission denied
    unwatchFn = null;
  }
}

export async function stopWatching(): Promise<void> {
  if (debounceTimer) {
    clearTimeout(debounceTimer);
    debounceTimer = null;
  }
  if (unwatchFn) {
    try {
      await unwatchFn();
    } catch {
      // Ignore unwatch errors
    }
    unwatchFn = null;
  }
  currentWatchPath = null;
}
