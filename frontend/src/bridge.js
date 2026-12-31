import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { open, save } from '@tauri-apps/plugin-dialog';

export function getStatus() {
  return invoke('get_status');
}

export function saveSettings(settings) {
  return invoke('save_settings', { settings });
}

export function scanInventory(targetRoot) {
  return invoke('scan_inventory', { targetRoot });
}

export function startRun(args) {
  return invoke('start_run', { args });
}

export function stopRun() {
  return invoke('stop_run');
}

export function listRuns() {
  return invoke('list_runs');
}

export function getRunDetail(runId) {
  return invoke('get_run_detail', { runId });
}

export function getFindings(runId, query) {
  return invoke('get_findings', { runId, query });
}

export function inspectFile(runId, relPath) {
  return invoke('inspect_file', { runId, relPath });
}

export function revealInExplorer(runId, relPath) {
  return invoke('reveal_in_explorer', { runId, relPath });
}

export async function pickFolder(defaultPath) {
  const chosen = await open({
    directory: true,
    multiple: false,
    defaultPath: defaultPath || undefined,
    title: 'Choose backup folder to audit (read-only)',
  });
  return typeof chosen === 'string' ? chosen : null;
}

export async function exportCsv(runId, onlyIssues) {
  const destPath = await save({
    defaultPath: `trust-issues-${runId.slice(0, 8)}.csv`,
    filters: [{ name: 'CSV Report', extensions: ['csv'] }],
    title: 'Save audit CSV report (choose a location off your backup drive)',
  });
  if (!destPath) return null;
  return invoke('export_csv_to_path', { runId, onlyIssues, destPath });
}

// A finding is opened in the folder its run read, which may not be the one chosen now.
export function previewUrl(finding) {
  const run = encodeURIComponent(finding.run_id);
  return `http://preview.localhost/file?run=${run}&path=${encodeURIComponent(finding.rel_path)}`;
}

export function onAuditEvent(handler) {
  return listen('audit-event', (event) => handler(event.payload));
}

// Windows asked to close the window while an audit runs.
export function onCloseAsked(handler) {
  return listen('close-asked', handler);
}

export function closeWindow() {
  return invoke('close_window');
}

export function onFolderDrop(onHover, onDrop) {
  return getCurrentWebview().onDragDropEvent((event) => {
    const t = event.payload.type;
    if (t === 'enter' || t === 'over') {
      onHover(true);
    } else if (t === 'leave') {
      onHover(false);
    } else if (t === 'drop') {
      onHover(false);
      const first = event.payload.paths?.[0];
      if (first) onDrop(first);
    }
  });
}
