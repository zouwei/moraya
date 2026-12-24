import { writable, get } from 'svelte/store';
import { load } from '@tauri-apps/plugin-store';
import { invoke } from '@tauri-apps/api/core';
import type { KbBinding } from '$lib/services/kb-sync/types';

export interface FileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  children?: FileEntry[];
}

export interface FilePreview {
  path: string;
  name: string;
  preview: string;
  modified: number; // seconds since UNIX epoch
}

export type SidebarViewMode = 'tree' | 'list';

export type GitAuthMethod = 'token' | 'password' | 'ssh';

export interface KnowledgeBaseGit {
  remoteUrl: string;
  configId: string;
  branch: string;
  autoCommit: boolean;
  autoSync: boolean;
  syncIntervalMin: number;
  lastSyncAt: number;
  authMethod?: GitAuthMethod;
}

export interface KnowledgeBase {
  id: string;
  name: string;
  path: string;
  lastAccessedAt: number;
  git?: KnowledgeBaseGit;
  picoraBinding?: KbBinding;
}

export type { KbBinding };

interface FilesState {
  openFolderPath: string | null;
  fileTree: FileEntry[];
  recentFiles: string[];
  sidebarViewMode: SidebarViewMode;
  filePreviews: FilePreview[];
  knowledgeBases: KnowledgeBase[];
  activeKnowledgeBaseId: string | null;
}

const FILES_STORE_FILE = 'files-prefs.json';
const KB_STORE_FILE = 'knowledge-bases.json';

/** Persist sidebar view mode to disk immediately (no debounce — toggles are infrequent). */
function persistViewMode(mode: SidebarViewMode) {
  load(FILES_STORE_FILE)
    .then(async (store) => {
      await store.set('sidebarViewMode', mode);
      await store.save();
    })
    .catch(() => { /* ignore persist errors */ });
}

/** Persist knowledge base list to disk. */
let kbPersistTimer: ReturnType<typeof setTimeout> | null = null;
function persistKnowledgeBases(kbs: KnowledgeBase[]) {
  if (kbPersistTimer) clearTimeout(kbPersistTimer);
  kbPersistTimer = setTimeout(async () => {
    try {
      const store = await load(KB_STORE_FILE);
      await store.set('knowledgeBases', kbs);
      await store.save();
    } catch { /* ignore persist errors */ }
  }, 200);
}

function createFilesStore() {
  const { subscribe, set, update } = writable<FilesState>({
    openFolderPath: null,
    fileTree: [],
    recentFiles: [],
    sidebarViewMode: 'list',
    filePreviews: [],
    knowledgeBases: [],
    activeKnowledgeBaseId: null,
  });

  return {
    subscribe,
    setOpenFolder(path: string, tree: FileEntry[]) {
      update(state => ({ ...state, activeKnowledgeBaseId: null, openFolderPath: path, fileTree: tree, filePreviews: [] }));
    },
    setFileTree(tree: FileEntry[]) {
      update(state => ({ ...state, fileTree: tree }));
    },
    setFilePreviews(previews: FilePreview[]) {
      update(state => ({ ...state, filePreviews: previews }));
    },
    setSidebarViewMode(mode: SidebarViewMode) {
      update(state => ({ ...state, sidebarViewMode: mode }));
      persistViewMode(mode);
    },
    addRecentFile(path: string) {
      update(state => {
        const recent = [path, ...state.recentFiles.filter(f => f !== path)].slice(0, 20);
        return { ...state, recentFiles: recent };
      });
    },
    clearFolder() {
      update(state => ({ ...state, openFolderPath: null, fileTree: [], filePreviews: [] }));
    },
    getState() {
      return get({ subscribe });
    },

    // ── Knowledge Base management ──

    addKnowledgeBase(kb: KnowledgeBase) {
      const isFirst = get({ subscribe }).knowledgeBases.length === 0;
      update(state => {
        const kbs = [...state.knowledgeBases, kb];
        persistKnowledgeBases(kbs);
        return {
          ...state,
          knowledgeBases: kbs,
          // Auto-activate the first KB added
          activeKnowledgeBaseId: state.activeKnowledgeBaseId ?? kb.id,
        };
      });
      // Load file tree for the first KB
      if (isFirst) {
        this.setActiveKnowledgeBase(kb.id);
      }
    },

    removeKnowledgeBase(id: string) {
      const wasActive = get({ subscribe }).activeKnowledgeBaseId === id;

      update(state => {
        const kbs = state.knowledgeBases.filter(kb => kb.id !== id);
        persistKnowledgeBases(kbs);

        // No KBs left — clear sidebar completely
        if (kbs.length === 0) {
          return {
            ...state,
            knowledgeBases: [],
            activeKnowledgeBaseId: null,
            openFolderPath: null,
            fileTree: [],
            filePreviews: [],
          };
        }

        // Removed a non-active KB — only update the list
        if (!wasActive) {
          return { ...state, knowledgeBases: kbs };
        }

        // Removed the active KB but others remain — switch to first
        return { ...state, knowledgeBases: kbs, activeKnowledgeBaseId: kbs[0].id };
      });

      // If switched to another KB, load its file tree
      const newState = get({ subscribe });
      if (newState.knowledgeBases.length > 0 && wasActive) {
        this.setActiveKnowledgeBase(newState.knowledgeBases[0].id);
      }
    },

    renameKnowledgeBase(id: string, name: string) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb =>
          kb.id === id ? { ...kb, name } : kb
        );
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    updateKnowledgeBase(id: string, patch: Partial<KnowledgeBase>) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb =>
          kb.id === id ? { ...kb, ...patch } : kb
        );
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    async setActiveKnowledgeBase(id: string): Promise<{ success: boolean; error?: string }> {
      const state = get({ subscribe });
      const kb = state.knowledgeBases.find(k => k.id === id);
      if (!kb) return { success: false, error: 'Knowledge base not found' };

      try {
        const allFiles = state.sidebarViewMode === 'tree';
        const tree = await invoke<FileEntry[]>('read_dir_recursive', {
          path: kb.path,
          depth: 3,
          allFiles,
        });

        const kbs = state.knowledgeBases.map(k =>
          k.id === id ? { ...k, lastAccessedAt: Date.now() } : k
        );
        persistKnowledgeBases(kbs);

        update(s => ({
          ...s,
          knowledgeBases: kbs,
          activeKnowledgeBaseId: id,
          openFolderPath: kb.path,
          fileTree: tree,
          filePreviews: [],
        }));
        return { success: true };
      } catch (e: unknown) {
        const error = typeof e === 'string' ? e : (e instanceof Error ? e.message : 'Folder inaccessible');
        return { success: false, error };
      }
    },

    getActiveKnowledgeBase(): KnowledgeBase | null {
      const state = get({ subscribe });
      if (!state.activeKnowledgeBaseId) return null;
      return state.knowledgeBases.find(k => k.id === state.activeKnowledgeBaseId) ?? null;
    },

    setKbBinding(id: string, binding: KbBinding) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb =>
          kb.id === id ? { ...kb, picoraBinding: binding } : kb
        );
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    clearKbBinding(id: string) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb =>
          kb.id === id ? { ...kb, picoraBinding: undefined } : kb
        );
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    updateKbStrategy(id: string, strategy: KbBinding['strategy']) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb => {
          if (kb.id !== id || !kb.picoraBinding) return kb;
          return { ...kb, picoraBinding: { ...kb.picoraBinding, strategy } };
        });
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    updateKbSyncReport(
      id: string,
      patch: Pick<KbBinding, 'lastSyncAt' | 'lastSyncReport' | 'lastSyncError'>,
    ) {
      update(state => {
        const kbs = state.knowledgeBases.map(kb => {
          if (kb.id !== id || !kb.picoraBinding) return kb;
          return { ...kb, picoraBinding: { ...kb.picoraBinding, ...patch } };
        });
        persistKnowledgeBases(kbs);
        return { ...state, knowledgeBases: kbs };
      });
    },

    /** Check if a path is already a knowledge base. */
    findKnowledgeBaseByPath(path: string): KnowledgeBase | undefined {
      const state = get({ subscribe });
      return state.knowledgeBases.find(kb => kb.path === path);
    },

    /** Find the knowledge base that contains a given file path (prefix match). */
    findKnowledgeBaseForFile(filePath: string): KnowledgeBase | undefined {
      const state = get({ subscribe });
      const normalized = filePath.replace(/\\/g, '/');
      return state.knowledgeBases.find(kb => {
        const kbPath = kb.path.replace(/\\/g, '/');
        const prefix = kbPath.endsWith('/') ? kbPath : kbPath + '/';
        return normalized.startsWith(prefix);
      });
    },

    /** Load persisted preferences from disk. Call once at app startup. */
    async loadPersistedPrefs() {
      try {
        const store = await load(FILES_STORE_FILE);
        const mode = await store.get<SidebarViewMode>('sidebarViewMode');
        if (mode === 'tree' || mode === 'list') {
          update(state => ({ ...state, sidebarViewMode: mode }));
        }
      } catch { /* first launch — no persisted prefs */ }

      // Load knowledge bases
      try {
        const kbStore = await load(KB_STORE_FILE);
        const kbs = await kbStore.get<KnowledgeBase[]>('knowledgeBases');
        if (Array.isArray(kbs) && kbs.length > 0) {
          update(state => ({ ...state, knowledgeBases: kbs }));
        }
      } catch { /* first launch — no KBs */ }
    },
  };
}

export const filesStore = createFilesStore();
