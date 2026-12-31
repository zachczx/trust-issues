<script>
  import Icon from './Icon.svelte';
  import { previewUrl } from './bridge.js';
  import {
    codeLabel,
    formatBytes,
    formatDateTime,
    formatDuration,
    formatNumber,
    formatTime,
    statusLabel,
    tierLabel,
  } from './format.js';

  let {
    activeTab,
    snapshot,
    activeRun,
    logs,
    selectedFinding,
    inspectData,
    inspectLoading,
    recentRuns,
    onChangeTab,
    onSelectRun,
    onResumeRun,
    onOpenPreview,
    onRevealFile,
    onCopyText,
  } = $props();

  let rawLog = $state(false);
  let running = $derived(snapshot?.running ?? false);
  let paused = $derived(!running && activeRun?.status === 'stopped');

  let pct = $derived(
    snapshot?.total_files > 0
      ? Math.min(100, (snapshot.checked_files / snapshot.total_files) * 100)
      : activeRun?.total_files > 0
        ? Math.min(100, (activeRun.checked_files / activeRun.total_files) * 100)
        : 0
  );

  function copyAllLogs() {
    const txt = (logs || []).map((l) => `[${l.ts}] ${l.level.toUpperCase()} ${l.message}`).join('\n');
    onCopyText(txt, 'Copied log to clipboard');
  }
</script>

<aside class="side-pane" aria-label="Log and inspector">
  <div class="side-tabs" role="tablist">
    {#each [['log', 'Log'], ['inspector', 'Inspector'], ['history', 'History']] as [id, label]}
      <button
        type="button"
        role="tab"
        aria-selected={activeTab === id}
        class="side-tab"
        onclick={() => onChangeTab(id)}
      >
        <span>{label}</span>
        {#if id === 'log' && running}
          <span class="side-tab-badge live"><span class="tiny-dot"></span>Live</span>
        {/if}
      </button>
    {/each}
  </div>

  {#if activeTab === 'log'}
    <div class="monitor">
      {#if running || activeRun}
        <div class="run-sheet">
          <div class={['progress', paused && 'paused']}>
            <div class="progress-step tabular">
              {#if running}
                {snapshot.eta_secs != null && snapshot.eta_secs > 1
                  ? `${formatDuration(snapshot.eta_secs)} left`
                  : `${pct.toFixed(1)}%`}
              {:else if activeRun?.status === 'completed'}
                Audit complete
              {:else if activeRun?.status === 'stopped'}
                Audit paused
              {:else}
                Audit finished
              {/if}
            </div>
            <div class="progress-detail" title={running ? snapshot.current_file : ''}>
              {#if running && snapshot.current_file}
                {snapshot.current_file}
              {:else if activeRun}
                {tierLabel(activeRun.tier)} · Started {formatDateTime(activeRun.started_at)}
              {/if}
            </div>
            <div class="progress-track">
              <div class="progress-fill" style={`width: ${pct}%`}></div>
            </div>
            <div class="progress-text">
              <span>{tierLabel(running ? snapshot.tier : activeRun?.tier)}</span>
              <strong>{formatNumber(running ? snapshot.checked_files : activeRun?.checked_files)} / {formatNumber(running ? snapshot.total_files : activeRun?.total_files)}</strong>
            </div>
          </div>

          <div class="run-summary tabular">
            <div>
              <span class="summary-label">Healthy</span>
              <strong>{formatNumber(running ? snapshot.ok_count : activeRun?.ok_count)}</strong>
            </div>
            <div>
              <span class="summary-label">Warnings</span>
              <strong>{formatNumber(running ? snapshot.warn_count : activeRun?.warn_count)}</strong>
            </div>
            <div>
              <span class="summary-label">Errors</span>
              <strong>{formatNumber(running ? snapshot.error_count : activeRun?.error_count)}</strong>
            </div>
            <div>
              <span class="summary-label">Not fully checked</span>
              <strong>{formatNumber(running ? snapshot.unverified_count : activeRun?.unverified_count)}</strong>
            </div>
          </div>

          {#if running}
            <div class="run-pace-bar">
              <span>{snapshot.files_per_sec.toFixed(1)} files/s · {snapshot.mb_per_sec.toFixed(1)} MB/s</span>
              <span>{formatDuration(snapshot.elapsed_secs)} elapsed</span>
            </div>
          {/if}
        </div>
      {/if}

      <div class="log-head">
        <span class="log-title">Activity</span>
        <div class="log-actions">
          <button type="button" class={['mini-btn', rawLog && 'on']} onclick={() => (rawLog = !rawLog)}>
            Verbose
          </button>
          <button type="button" class="mini-btn" disabled={!logs?.length} onclick={copyAllLogs}>
            Copy log
          </button>
        </div>
      </div>

      <div class="log-list">
        {#if !logs || logs.length === 0}
          <p class="muted-note">No runs yet.</p>
        {:else if rawLog}
          <pre class="mono raw-pre">{logs.map((l) => `${formatTime(l.ts)} [${l.level.toUpperCase()}] ${l.message}`).join('\n')}</pre>
        {:else}
          {#each logs as entry (entry.ts + entry.message + entry.id)}
            <div class="log-row">
              <span class="log-badge" data-level={entry.level}>
                <Icon
                  name={['error', 'warn', 'unverified'].includes(entry.level)
                    ? 'priority'
                    : entry.level === 'ok'
                      ? 'check'
                      : 'dot'}
                  size={13}
                />
              </span>
              <span class="log-msg">{entry.message}</span>
              <span class="log-time tabular">{formatTime(entry.ts)}</span>
            </div>
          {/each}
        {/if}
      </div>
    </div>

  {:else if activeTab === 'inspector'}
    <div class="inspector-pane">
      {#if !selectedFinding}
        <p class="muted-note">
          Select any file in the findings table to inspect its magic bytes, diagnostics, and read-only preview.
        </p>
      {:else}
        <div class="insp-card">
          <div class="insp-top">
            <span class={`pill pill-${selectedFinding.status}`}>
              {statusLabel(selectedFinding.status)}
            </span>
            <span class="insp-code">{codeLabel(selectedFinding.code)}</span>
          </div>

          <div class="insp-path path-text" title={selectedFinding.rel_path}>{selectedFinding.rel_path}</div>
          <p class="insp-msg">{selectedFinding.message}</p>

          {#if inspectData?.can_preview_image || inspectData?.can_preview_video_frame}
            <button
              type="button"
              class="preview-box"
              onclick={() => onOpenPreview(selectedFinding)}
              title="Open full viewer"
            >
              <img src={previewUrl(selectedFinding)} alt={selectedFinding.rel_path} loading="lazy" />
              <span class="preview-cap">
                {selectedFinding.media_kind === 'video' ? 'First video frame · Click to enlarge' : 'Click to inspect pixels'}
              </span>
            </button>
          {/if}

          <div class="insp-actions">
            <button type="button" class="button secondary compact" onclick={() => onRevealFile(selectedFinding)}>
              <Icon name="folder" size={16} />
              Reveal in Explorer
            </button>
            <button
              type="button"
              class="button ghost compact"
              onclick={() => onCopyText(inspectData?.abs_path || selectedFinding.rel_path, 'Path copied')}
            >
              <Icon name="copy" size={16} />
              Copy path
            </button>
          </div>
        </div>

        {#if inspectLoading}
          <p class="muted-note">Reading file header &amp; metadata…</p>
        {:else if inspectData}
          <div class="meta-card">
            <div class="meta-row">
              <span>Size</span>
              <strong class="tabular">{formatBytes(inspectData.size_bytes)} ({formatNumber(inspectData.size_bytes)} B)</strong>
            </div>
            <div class="meta-row">
              <span>Detected magic</span>
              <strong>{inspectData.detected_magic}</strong>
            </div>
            <div class="meta-row">
              <span>Extension</span>
              <strong>{inspectData.ext || '(none)'} ({inspectData.media_kind})</strong>
            </div>
          </div>

          {#if inspectData.head_hex}
            <div class="hex-card">
              <div class="hex-lbl">First 32 bytes</div>
              <code class="mono hex-val">{inspectData.head_hex}</code>
              <div class="hex-lbl" style="margin-top: 8px;">Last 32 bytes</div>
              <code class="mono hex-val">{inspectData.tail_hex}</code>
            </div>
          {/if}

          {#if inspectData.probe_summary}
            <details class="probe-details">
              <summary>ffprobe stream details</summary>
              <pre class="mono probe-pre">{JSON.stringify(inspectData.probe_summary, null, 2)}</pre>
            </details>
          {/if}
        {/if}
      {/if}
    </div>

  {:else}
    <div class="inspector-pane">
      {#if !recentRuns || recentRuns.length === 0}
        <p class="muted-note">Past audit runs are stored in SQLite off your backup drive.</p>
      {:else}
        {#each recentRuns as run (run.id)}
          <div class={['hist-card', activeRun?.id === run.id && 'current']}>
            <button type="button" class="hist-main" onclick={() => onSelectRun(run.id)}>
              <div class="hist-top">
                <span class="hist-tier">{tierLabel(run.tier)}</span>
                <span class={`pill pill-${run.error_count > 0 ? 'error' : run.unverified_count > 0 ? 'unverified' : run.warn_count > 0 ? 'warn' : run.status === 'completed' && run.checked_files > 0 ? 'ok' : 'neutral'}`}>
                  {run.status}
                </span>
              </div>
              <div class="hist-meta tabular">
                <span>{formatDateTime(run.started_at)}</span>
                <span>{formatNumber(run.checked_files)} / {formatNumber(run.total_files)}</span>
              </div>
              <div class="hist-counts tabular">
                <span>{formatNumber(run.ok_count)} ok</span>
                <span>·</span>
                <span>{formatNumber(run.warn_count)} warn</span>
                <span>·</span>
                <span>{formatNumber(run.error_count)} err</span>
                {#if run.unverified_count > 0}
                  <span>·</span>
                  <span>{formatNumber(run.unverified_count)} not fully checked</span>
                {/if}
              </div>
            </button>
            {#if run.status === 'stopped' && run.checked_files < run.total_files && !running}
              <button type="button" class="button secondary compact hist-resume" onclick={() => onResumeRun(run.id)}>
                <Icon name="play" size={14} />
                Resume
              </button>
            {/if}
          </div>
        {/each}
      {/if}
    </div>
  {/if}
</aside>

<style>
  .side-pane {
    container-type: inline-size;
    grid-area: side;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    padding-top: var(--space-1);
    overflow: hidden;
  }

  .side-tabs {
    display: flex;
    align-items: center;
    flex: none;
    min-height: 40px;
    gap: var(--space-1);
    margin: 0 var(--space-4);
    border-bottom: 1px solid var(--color-rule);
    position: relative;
  }

  .side-tab:first-child {
    margin-left: calc(-1 * var(--space-2));
  }

  .side-tab {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-height: var(--control);
    padding: 0 var(--space-2);
    border-radius: var(--radius-control);
    color: var(--color-muted);
    font-weight: 500;
    white-space: nowrap;
  }

  .side-tab:hover {
    color: var(--color-ink);
    background: var(--color-hover);
  }

  .side-tab[aria-selected='true'] {
    color: var(--color-ink);
  }

  .side-tab[aria-selected='true']::after {
    content: '';
    position: absolute;
    right: var(--space-2);
    bottom: -5px;
    left: var(--space-2);
    height: 2px;
    border-radius: 2px;
    background: var(--color-ink);
  }

  @supports (anchor-name: --open-tab) {
    .side-tab[aria-selected='true'] {
      anchor-name: --open-tab;
    }
    .side-tab[aria-selected='true']::after {
      content: none;
    }
    .side-tabs::after {
      content: '';
      position: absolute;
      right: calc(anchor(--open-tab right) + var(--space-2));
      bottom: -1px;
      left: calc(anchor(--open-tab left) + var(--space-2));
      height: 2px;
      border-radius: 2px;
      background: var(--color-ink);
      pointer-events: none;
      transition: left 180ms var(--ease-move), right 180ms var(--ease-move);
    }
  }

  .side-tab-badge {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 1px 6px;
    border-radius: var(--radius-full);
    background: var(--color-inset-hover);
    color: var(--color-muted);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .tiny-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--color-action);
  }

  .monitor,
  .inspector-pane {
    display: flex;
    flex-direction: column;
    flex: 1;
    gap: var(--space-3);
    padding: var(--space-3) var(--space-4) var(--space-3);
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    scrollbar-color: var(--color-rule) transparent;
  }

  /* Little Taps run sheet */
  .run-sheet {
    flex: none;
    overflow: hidden;
    border: 1px solid var(--color-edge);
    border-radius: var(--radius-card);
    background: var(--color-paper);
    box-shadow: var(--shadow-sheet);
  }

  .progress {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    padding: var(--space-3) var(--space-4);
    background: var(--color-run);
    color: var(--color-run-ink);
  }

  .progress.paused {
    background: var(--color-warn-surface);
    color: var(--color-warn-ink);
  }

  .progress-step {
    font-size: var(--text-title);
    font-variation-settings: var(--font-round);
    font-weight: 500;
    line-height: 32px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .progress-detail {
    min-height: 20px;
    margin-top: calc(-1 * var(--space-2));
    font-size: var(--text-caption);
    opacity: 0.9;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .progress-track {
    height: 6px;
    overflow: hidden;
    border-radius: var(--radius-full);
    background: color-mix(in srgb, currentColor 25%, transparent);
  }

  .progress-fill {
    height: 100%;
    border-radius: inherit;
    background: currentColor;
    transition: width 180ms var(--ease-move);
  }

  .progress-text {
    display: flex;
    justify-content: space-between;
    gap: var(--space-3);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .run-summary {
    display: grid;
    grid-auto-columns: auto;
    grid-auto-flow: column;
    align-items: end;
    justify-content: space-between;
    gap: var(--space-3);
    padding: 10px var(--space-4);
  }

  .summary-label {
    display: block;
    color: var(--color-subtle);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .run-summary strong {
    display: block;
    font-size: var(--text-title);
    font-variation-settings: var(--font-round);
    line-height: 32px;
  }

  .run-pace-bar {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: var(--space-2);
    margin: calc(-1 * var(--space-1)) var(--space-4) 10px;
    color: var(--color-subtle);
    font-size: var(--text-caption);
    line-height: 16px;
    font-variant-numeric: tabular-nums;
  }

  .log-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .log-title {
    font-size: var(--text-caption);
    font-weight: 500;
    color: var(--color-muted);
  }

  .log-actions {
    display: flex;
    gap: 4px;
  }

  .mini-btn {
    min-height: 26px;
    padding: 0 9px;
    border-radius: var(--radius-button);
    font-size: var(--text-caption);
    color: var(--color-muted);
  }

  .mini-btn:hover:not(:disabled) {
    background: var(--color-hover);
    color: var(--color-ink);
  }

  .mini-btn.on {
    background: var(--color-chosen);
    color: var(--color-ink);
    box-shadow: var(--shadow-chosen);
  }

  .log-list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .log-row {
    display: grid;
    grid-template-columns: 20px 1fr auto;
    gap: 8px;
    align-items: start;
    padding: 4px 6px;
    border-radius: 8px;
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .log-badge {
    width: 18px;
    height: 18px;
    border-radius: 999px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--color-subtle);
  }

  .log-badge[data-level='ok'] {
    color: var(--color-success);
  }

  .log-badge[data-level='warn'],
  .log-badge[data-level='unverified'] {
    background: var(--color-alert-fill);
    color: var(--color-alert-fill-ink);
  }

  .log-badge[data-level='error'] {
    background: var(--color-error-surface);
    color: var(--color-error-ink);
  }

  .log-msg {
    color: var(--color-ink);
    word-break: break-word;
  }

  .log-time {
    color: var(--color-subtle);
    white-space: nowrap;
  }

  .raw-pre {
    margin: 0;
    padding: 10px;
    border-radius: var(--radius-card);
    background: var(--color-sheet);
    border: 1px solid var(--color-edge);
    font-size: 11.5px;
    line-height: 17px;
    white-space: pre-wrap;
    word-break: break-all;
    color: var(--color-muted);
  }

  .insp-card,
  .meta-card,
  .hex-card,
  .probe-details,
  .hist-card {
    background: var(--color-sheet);
    border: 1px solid var(--color-edge);
    border-radius: var(--radius-card);
    padding: 12px 14px;
    box-shadow: var(--shadow-sheet);
  }

  .insp-card {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .insp-top {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .insp-code {
    font-weight: 500;
  }

  .insp-path {
    font-size: var(--text-caption);
    color: var(--color-subtle);
    word-break: break-all;
  }

  .insp-msg {
    margin: 0;
  }

  .preview-box {
    display: flex;
    flex-direction: column;
    border-radius: var(--radius-cell);
    overflow: hidden;
    background: var(--color-inset);
    border: 1px solid var(--color-rule-subtle);
    cursor: zoom-in;
  }

  .preview-box img {
    width: 100%;
    max-height: 200px;
    object-fit: contain;
    background: #111;
    display: block;
  }

  .preview-cap {
    padding: 6px 10px;
    font-size: var(--text-caption);
    color: var(--color-subtle);
    text-align: center;
  }

  .insp-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }

  .meta-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--text-caption);
  }

  .meta-row {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    color: var(--color-subtle);
  }

  .meta-row strong {
    color: var(--color-ink);
    text-align: right;
  }

  .hex-lbl {
    font-size: var(--text-caption);
    color: var(--color-subtle);
    margin-bottom: 4px;
  }

  .hex-val {
    display: block;
    font-size: 11px;
    line-height: 16px;
    word-break: break-all;
  }

  .probe-details summary {
    cursor: pointer;
    font-size: var(--text-caption);
    font-weight: 500;
    color: var(--color-muted);
  }

  .probe-pre {
    margin: 8px 0 0;
    max-height: 220px;
    overflow: auto;
    font-size: 11px;
    line-height: 15px;
    color: var(--color-muted);
  }

  .hist-card {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .hist-card.current {
    border-color: var(--color-action);
  }

  .hist-main {
    display: flex;
    flex-direction: column;
    gap: 4px;
    text-align: left;
    width: 100%;
  }

  .hist-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .hist-tier {
    font-weight: 500;
  }

  .hist-meta,
  .hist-counts {
    display: flex;
    gap: 8px;
    justify-content: space-between;
    font-size: var(--text-caption);
    color: var(--color-subtle);
  }

  .hist-counts {
    justify-content: flex-start;
  }

  .hist-resume {
    align-self: flex-start;
    min-height: 28px;
    font-size: var(--text-caption);
  }

  .muted-note {
    margin: 0;
    padding: 8px 2px;
    color: var(--color-subtle);
  }
</style>
