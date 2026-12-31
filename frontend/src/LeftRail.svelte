<script>
  import Icon from './Icon.svelte';
  import { formatBytes, formatNumber } from './format.js';

  let {
    settings,
    inventory,
    inventoryLoading,
    tools,
    selectedFolders,
    running,
    dbPath,
    onPickFolder,
    onRefreshInventory,
    onSaveSettings,
    onToggleFolder,
    onSelectAllFolders,
    onClearFolders,
  } = $props();

  let targetDraft = $state('');
  let concurrencyDraft = $state(2);
  let tinyPhotoKb = $state(1);
  let tinyVideoKb = $state(10);

  $effect(() => {
    targetDraft = settings?.target_root ?? '';
    concurrencyDraft = settings?.concurrency ?? 2;
    tinyPhotoKb = Math.max(1, Math.round((settings?.tiny_photo_bytes ?? 1024) / 1024));
    tinyVideoKb = Math.max(1, Math.round((settings?.tiny_video_bytes ?? 10240) / 1024));
  });

  function commitSettings() {
    onSaveSettings({
      ...settings,
      target_root: targetDraft.trim() || settings.target_root,
      concurrency: Number(concurrencyDraft),
      tiny_photo_bytes: Math.max(1, Number(tinyPhotoKb)) * 1024,
      tiny_video_bytes: Math.max(1, Number(tinyVideoKb)) * 1024,
    });
  }

  let concurrencyHint = $derived(
    concurrencyDraft <= 2
      ? 'HDD-safe (minimal head seeking)'
      : concurrencyDraft <= 4
        ? 'Balanced (NAS / fast HDD)'
        : 'High throughput (SSD / NVMe)'
  );
</script>

<aside class="setup" aria-label="Audit options">
  <div class="setup-heading-row">
    <h2>Audit options</h2>
    {#if running}
      <span class="setup-readonly-pill">Running</span>
    {:else}
      <span class="setup-readonly-pill">Read-only</span>
    {/if}
  </div>

  <div class="setup-scroll">
    <div class="field-group">
      <label class="field-label" for="target-root">Backup folder</label>
      <div class="field-action">
        <input
          id="target-root"
          class="path-input"
          type="text"
          bind:value={targetDraft}
          disabled={running}
          onblur={commitSettings}
          onkeydown={(e) => e.key === 'Enter' && (commitSettings(), onRefreshInventory(targetDraft))}
        />
        <div class="field-btns">
          <button
            class="icon-button"
            type="button"
            title="Browse for folder…"
            disabled={running}
            onclick={onPickFolder}
          >
            <Icon name="folder" size={16} />
          </button>
          <button
            class="icon-button"
            type="button"
            title="Refresh folder inventory"
            disabled={inventoryLoading || running}
            onclick={() => {
              commitSettings();
              onRefreshInventory(targetDraft);
            }}
          >
            <Icon name="refresh" size={16} />
          </button>
        </div>
      </div>
      <p class="help">Drop a folder anywhere onto the window, or browse. Files are never modified.</p>
    </div>

    <div class="field-group">
      <div class="label-row">
        <span class="field-label">Folders to audit</span>
        <span class="inline-links">
          <button type="button" class="link-button" disabled={running} onclick={onSelectAllFolders}>All</button>
          <span class="sep">·</span>
          <button type="button" class="link-button" disabled={running} onclick={onClearFolders}>None</button>
        </span>
      </div>

      {#if inventory?.folders?.length}
        <div class="folder-list">
          {#each inventory.folders as f (f.name)}
            <label class={['folder-row', selectedFolders.includes(f.name) && 'checked']}>
              <input
                type="checkbox"
                checked={selectedFolders.includes(f.name)}
                disabled={running}
                onchange={() => onToggleFolder(f.name)}
              />
              <span class="folder-name">{f.name}</span>
              <span class="folder-meta tabular">
                {formatNumber(f.total_files)} · {formatBytes(f.total_bytes)}
              </span>
            </label>
          {/each}
        </div>
      {:else if inventoryLoading}
        <p class="help">Scanning archive inventory…</p>
      {:else}
        <p class="help">Refresh to list subfolders.</p>
      {/if}
    </div>

    <div class="field-group">
      <div class="label-row">
        <label class="field-label" for="workers-slider">Read workers</label>
        <span class="pace-value tabular">{concurrencyDraft}</span>
      </div>
      <input
        id="workers-slider"
        class="slider"
        type="range"
        min="1"
        max="8"
        step="1"
        bind:value={concurrencyDraft}
        disabled={running}
        onchange={commitSettings}
      />
      <p class="help">{concurrencyHint}</p>
    </div>

    <div class="field-group">
      <span class="field-label">Tiny media warning threshold</span>
      <div class="paired-fields">
        <label class="mini-field">
          <span class="help">Photo (KB)</span>
          <input
            type="number"
            min="1"
            max="1024"
            bind:value={tinyPhotoKb}
            disabled={running}
            onchange={commitSettings}
          />
        </label>
        <label class="mini-field">
          <span class="help">Video (KB)</span>
          <input
            type="number"
            min="1"
            max="10240"
            bind:value={tinyVideoKb}
            disabled={running}
            onchange={commitSettings}
          />
        </label>
      </div>
    </div>

    <div class="field-group">
      <span class="field-label">Local decoders</span>
      <div class="tools-grid">
        {#each [['ffmpeg', tools?.ffmpeg], ['ffprobe', tools?.ffprobe], ['magick', tools?.magick], ['exiftool', tools?.exiftool]] as [name, ok]}
          <span class={['tool-chip', ok && 'ok']}>
            <Icon name={ok ? 'check' : 'close'} size={14} />
            {name}
          </span>
        {/each}
      </div>
      {#if dbPath}
        <p class="help db-path" title={dbPath}>Checkpoint DB: {dbPath}</p>
      {/if}
    </div>
  </div>
</aside>

<style>
  .setup {
    grid-area: setup;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    padding-top: var(--space-1);
  }

  .setup-heading-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
    flex: none;
    min-height: 40px;
    padding-inline: var(--space-4);
  }

  .setup-heading-row h2 {
    margin: 0;
    font-size: var(--text-card);
    line-height: 24px;
  }

  .setup-readonly-pill {
    padding: 2px 8px;
    border-radius: var(--radius-full);
    background: var(--color-inset);
    color: var(--color-muted);
    font-size: var(--text-caption);
    line-height: 16px;
    font-weight: 500;
  }

  .setup > * {
    animation: enter-left 150ms cubic-bezier(0, 0, 0, 1);
  }

  .setup-scroll {
    flex: 1;
    min-height: 0;
    padding: var(--space-2) var(--space-4) var(--space-5);
    overflow-y: auto;
    scrollbar-color: var(--color-rule) transparent;
    mask-image: linear-gradient(to top, transparent, #000 var(--space-4));
  }

  .field-group {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
    margin-bottom: var(--space-4);
  }

  .field-label {
    color: var(--color-ink);
    font-weight: 500;
    font-size: var(--text-body);
  }

  .label-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: var(--space-3);
  }

  .field-action {
    position: relative;
  }

  .field-action input {
    padding-right: 68px;
  }

  .field-btns {
    position: absolute;
    top: 0;
    right: 0;
    display: flex;
  }

  .field-btns .icon-button {
    border-radius: var(--radius-control);
  }

  .help {
    margin: 0;
    color: var(--color-subtle);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  .db-path {
    margin-top: 2px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .inline-links {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .link-button {
    min-height: 24px;
    padding: 0 4px;
    border-radius: 6px;
    color: var(--color-action);
    font-size: var(--text-caption);
    font-weight: 500;
  }

  .link-button:hover:not(:disabled) {
    background: var(--color-hover);
  }

  .sep {
    color: var(--color-subtle);
  }

  .folder-list {
    display: flex;
    flex-direction: column;
    gap: 3px;
    margin-top: 2px;
  }

  .folder-row {
    display: grid;
    grid-template-columns: auto 1fr auto;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    padding: 4px 8px;
    border-radius: var(--radius-cell);
    cursor: pointer;
  }

  .folder-row:hover {
    background: var(--color-hover);
  }

  .folder-row.checked {
    background: color-mix(in srgb, var(--color-saved) 70%, transparent);
  }

  .folder-row input {
    width: auto;
    height: auto;
    margin: 0;
    accent-color: var(--color-action);
  }

  .folder-name {
    font-weight: 500;
    color: var(--color-ink);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .folder-meta {
    font-size: var(--text-caption);
    color: var(--color-subtle);
    white-space: nowrap;
  }

  .pace-value {
    font-weight: 500;
  }

  input.slider {
    height: var(--control);
    margin-block: -4px;
    padding: 0;
    border: 0;
    background: transparent;
    accent-color: var(--color-action);
    cursor: pointer;
  }

  .paired-fields {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: var(--space-2);
    margin-top: 2px;
  }

  .mini-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .tools-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 2px;
  }

  .tool-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: 24px;
    padding: 0 8px;
    border-radius: var(--radius-full);
    font-size: var(--text-caption);
    background: var(--color-inset);
    color: var(--color-subtle);
  }

  .tool-chip.ok {
    background: var(--color-saved);
    color: var(--color-tonal-ink);
  }
</style>
