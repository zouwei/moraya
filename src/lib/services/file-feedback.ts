import { get } from 'svelte/store';
import { t } from '$lib/i18n';
import { ask, message } from '$lib/utils/native-dialog';

// Only translate known IPC errors. Never display raw paths or OS diagnostics.
export function fileErrorKey(error: unknown): string {
  switch (error instanceof Error ? error.message : error) {
    case 'Access denied: path outside allowed directory': return 'file_error.location';
    case 'Permission denied': return 'file_error.permission';
    case 'File not found': return 'file_error.missing';
    default: return 'file_error.other';
  }
}

export async function reportOpenFailure(error: unknown): Promise<void> {
  const tr = get(t);
  await message(tr(fileErrorKey(error)), { title: tr('file_error.open'), kind: 'error' });
}

// A rejected write must never count as consent to close. A dismissed picker
// already returns false, without raising another dialog.
export async function saveWithRecovery(
  write: (asNew: boolean) => Promise<boolean>,
  asNew: boolean,
  onAutoFailure?: (reason: string) => void,
): Promise<boolean> {
  for (;;) {
    try {
      return await write(asNew);
    } catch (error) {
      const reason = fileErrorKey(error);
      if (onAutoFailure) {
        onAutoFailure(reason);
        return false;
      }
      const tr = get(t);
      const retry = await ask(tr(reason), {
        title: tr('file_error.save'), kind: 'error',
        okLabel: tr('file_error.retry'), cancelLabel: tr('common.cancel'),
      });
      if (!retry) return false;
      asNew = true;
    }
  }
}

// Stop at the first unsuccessful save. Discard applies to this tab only.
export async function confirmDirtyTabs<T extends { fileName: string }>(
  tabs: T[], activate: (tab: T) => Promise<void>, save: () => Promise<boolean>,
): Promise<boolean> {
  const tr = get(t);
  for (const tab of tabs) {
    await activate(tab);
    const shouldSave = await ask(tr('tabs.unsaved_msg', { fileName: tab.fileName }), {
      title: tr('tabs.unsaved_title'), kind: 'warning',
      okLabel: tr('tabs.save'), cancelLabel: tr('tabs.discard'),
    });
    if (shouldSave && !(await save())) return false;
  }
  return true;
}
