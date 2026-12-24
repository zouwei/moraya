import { beforeEach, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { ask, message } from '$lib/utils/native-dialog';
import { editorStore } from '$lib/stores/editor-store';
import { filesStore } from '$lib/stores/files-store';
import { confirmDirtyTabs, fileErrorKey, reportOpenFailure, saveWithRecovery } from './file-feedback';
import { openFile, openFolder, saveFileAs } from './file-service';

// Vite loads core's JSON bundles in the app; Node cannot preload them directly.
// Keep the real desktop translations and stub only the background preload.
vi.mock('@moraya/core/i18n', async importOriginal => ({
  ...await importOriginal<typeof import('@moraya/core/i18n')>(),
  preloadAllLocales: async () => {},
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('$lib/utils/native-dialog', () => ({ ask: vi.fn(), message: vi.fn(), queueDocumentPicker: (run: () => unknown) => run() }));
vi.mock('$lib/stores/editor-store', () => ({ editorStore: { setDirty: vi.fn(), setCurrentFile: vi.fn(), setContent: vi.fn() } }));
vi.mock('$lib/stores/files-store', () => ({ filesStore: { addRecentFile: vi.fn(), setOpenFolder: vi.fn() } }));
vi.mock('$lib/editor/doc-cache', () => ({ invalidateDocCache: vi.fn() }));
const denied = 'Access denied: path outside allowed directory';
beforeEach(() => vi.resetAllMocks());

it('keeps all unsaved tabs open and stops prompting after a denied save', async () => {
  vi.mocked(ask).mockResolvedValueOnce(true).mockResolvedValueOnce(false);
  vi.mocked(invoke).mockResolvedValueOnce({ path: 'C:\\Development\\example.md', token: null });
  vi.mocked(invoke).mockRejectedValueOnce(denied);
  const activate = vi.fn();
  const result = await confirmDirtyTabs([{ fileName: 'one' }, { fileName: 'two' }], activate,
    () => saveWithRecovery(() => saveFileAs('draft'), true));
  expect(result).toBe(false);
  expect(activate).toHaveBeenCalledTimes(1);
  expect(editorStore.setDirty).not.toHaveBeenCalled();
  expect(editorStore.setCurrentFile).not.toHaveBeenCalled();
  expect(filesStore.addRecentFile).not.toHaveBeenCalled();
});

it('retries a failed write as Save As and preserves Typst content', async () => {
  vi.mocked(ask).mockResolvedValueOnce(true);
  vi.mocked(invoke).mockResolvedValueOnce({ path: 'D:\\draft.typ', token: null });
  const saved = await saveWithRecovery(asNew => asNew ? saveFileAs('= Draft', undefined, 'typst') : Promise.reject(denied), false);
  expect(saved).toBe(true);
  expect(invoke).toHaveBeenCalledWith('write_file', { path: 'D:\\draft.typ', content: '= Draft' });
});

it('keeps cancellation quiet', async () => {
  vi.mocked(invoke).mockResolvedValueOnce(null);
  expect(await saveWithRecovery(() => saveFileAs('draft'), true)).toBe(false);
  expect(ask).not.toHaveBeenCalled();
});

it('notifies auto-save failures without a dialog', async () => {
  const notify = vi.fn();
  expect(await saveWithRecovery(() => Promise.reject(new Error('Permission denied')), false, notify)).toBe(false);
  expect(notify).toHaveBeenCalledWith('file_error.permission');
  expect(ask).not.toHaveBeenCalled();
});

it('reports blocked files and folders without replacing the current document', async () => {
  vi.mocked(invoke).mockRejectedValue(denied);
  await openFile().catch(reportOpenFailure);
  await openFolder();
  expect(message).toHaveBeenCalledTimes(2);
  expect(message).toHaveBeenCalledWith(expect.stringContaining('home directory'), expect.objectContaining({ kind: 'error' }));
  expect(editorStore.setContent).not.toHaveBeenCalled();
  expect(filesStore.setOpenFolder).not.toHaveBeenCalled();
});

it('distinguishes missing files and hides raw OS details', () => {
  expect(fileErrorKey('File not found')).toBe('file_error.missing');
  expect(fileErrorKey('unrecognized /private/path')).toBe('file_error.other');
});

it('uses the native selection for a restricted Save As and later saves without granting siblings', async () => {
  const { readDocument, writeDocumentText, documentTimes } = await import('./document-access');
  const path = 'C:\\Development\\Test\\example.md';
  const sibling = 'C:\\Development\\Test\\private.md';
  vi.mocked(invoke).mockResolvedValueOnce({ path, token: 'one-file' });
  await saveFileAs('draft');
  await writeDocumentText(path, 'auto');
  await readDocument(sibling);
  await documentTimes([path, sibling]);
  expect(invoke).toHaveBeenCalledWith('document_write', { path, token: 'one-file', content: 'draft' });
  expect(invoke).toHaveBeenCalledWith('document_write', { path, token: 'one-file', content: 'auto' });
  expect(invoke).toHaveBeenCalledWith('read_file', { path: sibling });
  expect(invoke).toHaveBeenCalledWith('document_mtimes', { paths: [path, sibling], tokens: { [path]: 'one-file' } });
});

it('routes nested documents through the folder grant and transfers only a narrowed token', async () => {
  const { pickDocument, readDocument, transferDocument, acceptDocument } = await import('./document-access');
  const folder = 'C:\\Work';
  const path = `${folder}\\docs\\paper.typ`;
  vi.mocked(invoke).mockResolvedValueOnce({ path: folder, token: 'folder' });
  await pickDocument('folder');
  await readDocument(path);
  expect(invoke).toHaveBeenCalledWith('document_read', { path, token: 'folder' });
  await readDocument('C:\\Work2\\paper.typ');
  expect(invoke).toHaveBeenCalledWith('read_file', { path: 'C:\\Work2\\paper.typ' });
  vi.mocked(invoke).mockResolvedValueOnce('narrow');
  acceptDocument(path, await transferDocument(path));
  await readDocument(path);
  expect(invoke).toHaveBeenLastCalledWith('document_read', { path, token: 'narrow' });
});
