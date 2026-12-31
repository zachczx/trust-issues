<script>
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import LeftRail from './LeftRail.svelte';
  import CenterPane from './CenterPane.svelte';
  import RightPane from './RightPane.svelte';
  import PreviewModal from './PreviewModal.svelte';
  import {
    exportCsv,
    getFindings,
    getRunDetail,
    getStatus,
    inspectFile,
    listRuns,
    onAuditEvent,
    onFolderDrop,
    pickFolder,
    revealInExplorer,
    saveSettings,
    scanInventory,
    startRun,
    stopRun,
  } from './bridge.js';
  import { tierLabel } from './format.js';

  let settings = $state({
    target_root: '',
    concurrency: 2,
    theme: 'system',
    tiny_photo_bytes: 1024,
    tiny_video_bytes: 10240,
  });
  let tools = $state({ ffmpeg: false, ffprobe: false, magick: false, exiftool: false });
  let dbPath = $state('');
  let inventory = $state(null);
  let inventoryLoading = $state(false);
  let snapshot = $state({ running: false });
  let recentRuns = $state([]);
  let activeRun = $state(null);
  let folderProgress = $state([]);
  let logs = $state([]);

  let railOpen = $state(false);
  let rightTab = $state('log');
  let selectedTier = $state('tier1');
  let selectedFolders = $state([]);
  let dropActive = $state(false);

  // Resizable outer panes (Little Taps pattern)
  let setupW = $state(Number(localStorage.getItem('aa-setup-w')) || 320);
  let sideW = $state(Number(localStorage.getItem('aa-side-w')) || 384);
  let resizing = $state('');

  let statusFilter = $state('issues');
  let folderFilter = $state('all');
  let searchQuery = $state('');
  let findings = $state([]);
  let findingsTotal = $state(0);
  let findingsLoading = $state(false);

  let selectedFinding = $state(null);
  let inspectData = $state(null);
  let inspectLoading = $state(false);
  let previewFinding = $state(null);

  let toastMsg = $state('');
  let toastTimer = null;
  let pulseParity = $state(0);

  function showToast(msg) {
    toastMsg = msg;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toastMsg = ''), 3000);
  }

  function applyTheme(mode) {
    const prefersDark = window.matchMedia('(prefers-color-scheme: dark)').matches;
    const effective = mode === 'dark' || (mode === 'system' && prefersDark) ? 'dark' : 'light';
    document.documentElement.dataset.theme = effective;
  }

  async function cycleTheme() {
    const order = ['system', 'light', 'dark'];
    const next = order[(order.indexOf(settings.theme || 'system') + 1) % order.length];
    await handleSaveSettings({ ...settings, theme: next });
    showToast(`Theme: ${next}`);
  }

  async function loadInitialStatus() {
    const data = await getStatus();
    settings = data.settings;
    tools = data.tools;
    dbPath = data.db_path || '';
    snapshot = data.snapshot;
    recentRuns = data.recent_runs || [];
    if (data.mica) {
      document.documentElement.dataset.mica = '';
    }
    applyTheme(settings.theme);

    if (data.inventory) {
      inventory = data.inventory;
      selectedFolders = inventory.folders.map((f) => f.name);
    } else if (settings.target_root) {
      handleRefreshInventory(settings.target_root);
    } else {
      railOpen = true;
    }

    if (snapshot?.running && snapshot.run_id) {
      await loadRun(snapshot.run_id);
      railOpen = false;
    } else if (recentRuns.length > 0) {
      await loadRun(recentRuns[0].id);
    }
  }

  async function handleRefreshInventory(targetRoot) {
    inventoryLoading = true;
    try {
      const inv = await scanInventory(targetRoot || settings.target_root);
      inventory = inv;
      selectedFolders = inv.folders.map((f) => f.name);
    } catch (err) {
      showToast(String(err));
    } finally {
      inventoryLoading = false;
    }
  }

  async function handlePickFolder() {
    const chosen = await pickFolder(settings.target_root);
    if (!chosen) return;
    await handleSaveSettings({ ...settings, target_root: chosen });
    await handleRefreshInventory(chosen);
  }

  async function handleSaveSettings(next) {
    settings = next;
    applyTheme(next.theme);
    try {
      settings = await saveSettings(next);
    } catch (err) {
      showToast(String(err));
    }
  }

  async function loadRun(runId) {
    try {
      const data = await getRunDetail(runId);
      activeRun = data.run;
      folderProgress = data.folders || [];
      logs = data.logs || [];
      await loadFindings();
    } catch (err) {
      showToast(String(err));
    }
  }

  let findingsRefreshTimer = null;
  function scheduleFindingsRefresh() {
    if (findingsRefreshTimer) return;
    findingsRefreshTimer = setTimeout(async () => {
      findingsRefreshTimer = null;
      await loadFindings();
      if (activeRun?.id) {
        try {
          const data = await getRunDetail(activeRun.id);
          activeRun = data.run;
          folderProgress = data.folders || [];
        } catch {
          // ignore transient error
        }
      }
    }, 650);
  }

  async function loadFindings() {
    if (!activeRun?.id) return;
    findingsLoading = true;
    try {
      const page = await getFindings(activeRun.id, {
        status: statusFilter,
        folder: folderFilter,
        q: searchQuery,
        limit: 300,
        offset: 0,
      });
      findings = page.items || [];
      findingsTotal = page.total || 0;
    } finally {
      findingsLoading = false;
    }
  }

  async function handleStartAudit(resumeRunId = null) {
    try {
      const args = resumeRunId
        ? { resume_run_id: resumeRunId, concurrency: settings.concurrency }
        : {
            tier: selectedTier,
            // No list means every folder, so one added since the last refresh is audited too.
            folders: allFolders ? null : selectedFolders,
            concurrency: settings.concurrency,
            target_root: settings.target_root,
          };
      const run = await startRun(args);
      activeRun = run;
      logs = [];
      findings = [];
      findingsTotal = 0;
      folderProgress = [];
      railOpen = false;
      rightTab = 'log';
      recentRuns = await listRuns();
    } catch (err) {
      showToast(String(err));
    }
  }

  async function handleStopAudit() {
    await stopRun();
    showToast('Stopping cleanly and saving checkpoint…');
  }

  async function handleExportCsv(runId, onlyIssues) {
    try {
      const savedPath = await exportCsv(runId, onlyIssues);
      if (savedPath) showToast(`Saved CSV to ${savedPath}`);
    } catch (err) {
      showToast(String(err));
    }
  }

  async function handleSelectFinding(item) {
    selectedFinding = item;
    rightTab = 'inspector';
    inspectLoading = true;
    inspectData = null;
    try {
      inspectData = await inspectFile(item.run_id, item.rel_path);
    } catch (err) {
      showToast(String(err));
    } finally {
      inspectLoading = false;
    }
  }

  async function handleRevealFile(item) {
    try {
      await revealInExplorer(item.run_id, item.rel_path);
    } catch (err) {
      showToast(String(err));
    }
  }

  async function copyText(txt, label) {
    try {
      await navigator.clipboard.writeText(txt);
      showToast(label || 'Copied');
    } catch {
      showToast('Copy failed');
    }
  }

  function startResize(which, e) {
    e.preventDefault();
    resizing = which;
    const startX = e.clientX;
    const startVal = which === 'left' ? setupW : sideW;

    function onMove(ev) {
      const dx = ev.clientX - startX;
      if (which === 'left') {
        setupW = Math.max(264, Math.min(460, startVal + dx));
      } else {
        sideW = Math.max(300, Math.min(540, startVal - dx));
      }
    }
    function onUp() {
      resizing = '';
      localStorage.setItem('aa-setup-w', String(setupW));
      localStorage.setItem('aa-side-w', String(sideW));
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    }
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  }

  function handleKeydown(e) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'b') {
      e.preventDefault();
      railOpen = !railOpen;
    } else if ((e.ctrlKey || e.metaKey) && e.key === '3') {
      e.preventDefault();
      rightTab = rightTab === 'log' ? 'inspector' : 'log';
    } else if ((e.ctrlKey || e.metaKey) && e.key === '1' && !snapshot.running) {
      e.preventDefault();
      selectedTier = 'tier1';
    } else if ((e.ctrlKey || e.metaKey) && e.key === '2' && !snapshot.running) {
      e.preventDefault();
      selectedTier = 'tier2';
    } else if ((e.ctrlKey || e.metaKey) && e.key === '4' && !snapshot.running) {
      e.preventDefault();
      selectedTier = 'tier3';
    } else if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !snapshot.running && inventory && !noFolders) {
      e.preventDefault();
      handleStartAudit(null);
    }
  }

  let allFolders = $derived(selectedFolders.length === (inventory?.folders?.length ?? 0));
  let noFolders = $derived(!allFolders && selectedFolders.length === 0);
  let folderScope = $derived(
    allFolders
      ? 'All folders'
      : noFolders
        ? 'No folders chosen'
        : `${selectedFolders.length} selected ${selectedFolders.length === 1 ? 'folder' : 'folders'}`
  );
  let planSummary = $derived(`${settings.concurrency} workers · ${folderScope}`);

  onMount(() => {
    loadInitialStatus();

    let unlistenAudit = null;
    let unlistenDrop = null;

    onAuditEvent(async (msg) => {
      if (msg.type === 'progress') {
        snapshot = msg.snapshot;
        if (msg.snapshot.running) {
          pulseParity = pulseParity === 1 ? 2 : 1;
          scheduleFindingsRefresh();
        }
      } else if (msg.type === 'log') {
        logs = [...logs.slice(-499), { id: Date.now() + Math.random(), ...msg }];
      } else if (msg.type === 'finding') {
        scheduleFindingsRefresh();
      } else if (msg.type === 'run_finished') {
        recentRuns = await listRuns();
        if (msg.run_id) await loadRun(msg.run_id);
        showToast(
          msg.status !== 'completed'
            ? `Audit stopped: ${msg.checked_files.toLocaleString()} files checked`
            : msg.error_count > 0
              ? `Audit finished: ${msg.error_count} errors found`
              : msg.unverified_count > 0
                ? `Audit finished: ${msg.unverified_count} not fully checked`
                : `Audit finished: ${msg.checked_files.toLocaleString()} files checked`
        );
      }
    }).then((fn) => (unlistenAudit = fn));

    onFolderDrop(
      (hover) => (dropActive = hover),
      async (folderPath) => {
        if (snapshot.running) return;
        await handleSaveSettings({ ...settings, target_root: folderPath });
        await handleRefreshInventory(folderPath);
        showToast(`Backup root set (read-only): ${folderPath}`);
      }
    ).then((fn) => (unlistenDrop = fn));

    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const onScheme = () => settings.theme === 'system' && applyTheme('system');
    media.addEventListener('change', onScheme);

    return () => {
      if (unlistenAudit) unlistenAudit();
      if (unlistenDrop) unlistenDrop();
      media.removeEventListener('change', onScheme);
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} />

<div class={['app-shell', dropActive && 'drop-active']}>
  <header class="topbar">
    <div class="topbar-left">
      <button
        type="button"
        class={['rail-toggle', railOpen && 'active']}
        title="Audit options (Ctrl+B)"
        onclick={() => (railOpen = !railOpen)}
      >
        <Icon name="panel" size={18} />
        <span>Options</span>
      </button>

      <div class="mode-switch" role="radiogroup" aria-label="Audit depth">
        {#each [
          ['tier1', 'Structure'],
          ['tier2', 'Photos + Probes'],
          ['tier3', 'Deep Video'],
        ] as [id, label]}
          <button
            type="button"
            role="radio"
            aria-checked={selectedTier === id}
            class={[selectedTier === id && 'selected']}
            disabled={snapshot.running}
            onclick={() => (selectedTier = id)}
          >
            <span>
              {#if selectedTier === id}<Icon name="check" size={14} />{/if}
              {label}
            </span>
          </button>
        {/each}
      </div>
    </div>

    {#if !railOpen}
      <div class="topbar-center">
        <span class="topbar-plan">{planSummary}</span>
        <span class="topbar-path keep-end" title={settings.target_root}>{settings.target_root}</span>
      </div>
    {:else}
      <div class="topbar-center"></div>
    {/if}

    <div class="topbar-actions">
      <span class="pill pill-readonly" title="No destructive operations exist anywhere in this app">
        <Icon name="shield" size={14} />
        Read-only
      </span>

      <div class={['run-state', snapshot.running && 'active']}>
        <span class="state-dot" data-pulse={pulseParity}></span>
        <span>
          {#if snapshot.running}
            {tierLabel(snapshot.tier)}
          {:else if activeRun}
            {activeRun.status}
          {:else}
            Idle
          {/if}
        </span>
      </div>

      {#if snapshot.running}
        <button type="button" class="button stop compact" onclick={handleStopAudit}>
          <Icon name="stop" size={16} />
          Stop
        </button>
      {/if}

      <button
        type="button"
        class="icon-button"
        title={`Theme: ${settings.theme} (click to cycle)`}
        onclick={cycleTheme}
      >
        <Icon name="theme" size={18} />
      </button>
    </div>
  </header>

  <div
    class={['workspace', !railOpen && 'setup-collapsed', resizing && 'is-resizing']}
    style={`--setup-w: ${setupW}px; --side-w: ${sideW}px;`}
  >
    {#if railOpen}
      <LeftRail
        {settings}
        {inventory}
        {inventoryLoading}
        {tools}
        {selectedFolders}
        running={snapshot.running}
        {dbPath}
        onPickFolder={handlePickFolder}
        onRefreshInventory={handleRefreshInventory}
        onSaveSettings={handleSaveSettings}
        onToggleFolder={(name) => {
          selectedFolders = selectedFolders.includes(name)
            ? selectedFolders.filter((f) => f !== name)
            : [...selectedFolders, name];
        }}
        onSelectAllFolders={() => (selectedFolders = (inventory?.folders || []).map((f) => f.name))}
        onClearFolders={() => (selectedFolders = [])}
      />
      <button
        type="button"
        class={['pane-splitter', 'split-left', resizing === 'left' && 'dragging']}
        aria-label="Resize options pane"
        onpointerdown={(e) => startResize('left', e)}
      >
        <span class="splitter-line"></span>
      </button>
    {/if}

    <CenterPane
      {inventory}
      {inventoryLoading}
      {activeRun}
      {snapshot}
      {folderProgress}
      {findings}
      {findingsTotal}
      {findingsLoading}
      {selectedTier}
      {selectedFolders}
      {folderScope}
      {noFolders}
      {selectedFinding}
      {statusFilter}
      {folderFilter}
      {searchQuery}
      onStartAudit={() => handleStartAudit(null)}
      onResumeAudit={(id) => handleStartAudit(id)}
      onStopAudit={handleStopAudit}
      onExportCsv={handleExportCsv}
      onSelectFinding={handleSelectFinding}
      onOpenPreview={(item) => (previewFinding = item)}
      onChangeStatusFilter={(s) => {
        statusFilter = s;
        loadFindings();
      }}
      onChangeFolderFilter={(f) => {
        folderFilter = f;
        loadFindings();
      }}
      onChangeSearch={(q) => {
        searchQuery = q;
        loadFindings();
      }}
    />

    <button
      type="button"
      class={['pane-splitter', 'split-right', resizing === 'right' && 'dragging']}
      aria-label="Resize side pane"
      onpointerdown={(e) => startResize('right', e)}
    >
      <span class="splitter-line"></span>
    </button>

    <RightPane
      activeTab={rightTab}
      {snapshot}
      {activeRun}
      {logs}
      {selectedFinding}
      {inspectData}
      {inspectLoading}
      {recentRuns}
      onChangeTab={(t) => (rightTab = t)}
      onSelectRun={loadRun}
      onResumeRun={(id) => handleStartAudit(id)}
      onOpenPreview={(item) => (previewFinding = item)}
      onRevealFile={handleRevealFile}
      onCopyText={copyText}
    />
  </div>

  <PreviewModal
    finding={previewFinding}
    onClose={() => (previewFinding = null)}
    onReveal={handleRevealFile}
  />

  {#if toastMsg}
    <div class="toast" role="status">{toastMsg}</div>
  {/if}
</div>

<style>
  .app-shell {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100vh;
  }

  .app-shell.drop-active::after {
    content: 'Drop folder to audit (read-only)';
    position: fixed;
    inset: 10px;
    z-index: 65;
    display: flex;
    align-items: flex-end;
    justify-content: center;
    padding-bottom: var(--space-6);
    border: 2px dashed var(--color-action);
    border-radius: var(--radius-card);
    background: color-mix(in srgb, var(--color-action) 10%, transparent);
    color: var(--color-ink);
    font-weight: 500;
    pointer-events: none;
  }

  .topbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-3);
    min-height: 46px;
    padding: 6px var(--space-4) 6px var(--space-4);
  }

  .topbar-left {
    display: flex;
    align-items: center;
    gap: var(--space-3);
    flex: none;
  }

  .topbar-center {
    display: flex;
    align-items: baseline;
    gap: var(--space-2);
    flex: 1 1 0;
    min-width: 0;
    padding: 0 var(--space-2);
  }

  .topbar-plan {
    flex: none;
    font-weight: 500;
    white-space: nowrap;
  }

  .topbar-path {
    flex: 1 1 auto;
    min-width: 0;
    color: var(--color-subtle);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .topbar-actions {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--space-2);
    flex: none;
  }

  .rail-toggle {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
    height: var(--control);
    padding: 0 var(--space-3);
    border-radius: var(--radius-button);
    color: var(--color-muted);
    font-weight: 500;
    transition: background-color 140ms var(--ease-move), border-radius var(--spring-fast);
  }

  .rail-toggle:hover,
  .rail-toggle.active {
    background: var(--color-hover);
    color: var(--color-ink);
  }

  /* Little Taps segmented mode switch */
  .mode-switch {
    display: grid;
    flex: none;
    grid-auto-columns: auto;
    grid-auto-flow: column;
    border-radius: var(--radius-button);
    background: var(--color-hover);
  }

  .mode-switch button {
    min-height: var(--control);
    padding: 0 22px;
    border: 3px solid transparent;
    border-radius: var(--radius-button);
    background-clip: padding-box;
    color: var(--color-muted);
    font-weight: 500;
    white-space: nowrap;
  }

  .mode-switch span {
    position: relative;
  }

  .mode-switch :global(svg) {
    position: absolute;
    top: 2px;
    right: calc(100% + 4px);
    color: var(--color-action);
  }

  .mode-switch button:hover:not(:disabled) {
    color: var(--color-ink);
  }

  .mode-switch button.selected,
  .mode-switch button.selected:hover {
    background-color: var(--color-chosen);
    color: var(--color-ink);
    box-shadow: var(--shadow-chosen);
  }

  .run-state {
    display: flex;
    align-items: center;
    gap: var(--space-2);
    color: var(--color-muted);
    font-weight: 500;
    white-space: nowrap;
  }

  .state-dot {
    position: relative;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: currentColor;
  }

  .run-state.active .state-dot {
    background: var(--color-action);
  }

  .run-state.active .state-dot::after {
    content: '';
    position: absolute;
    inset: 0;
    border-radius: 50%;
    background: inherit;
    opacity: 0;
  }

  .run-state.active .state-dot[data-pulse='1']::after {
    animation: pulse-odd 520ms var(--ease-move);
  }

  .run-state.active .state-dot[data-pulse='2']::after {
    animation: pulse-even 520ms var(--ease-move);
  }

  /* Little Taps 3-pane resizable grid */
  .workspace {
    display: grid;
    flex: 1;
    min-height: 0;
    padding: 0 var(--space-2) var(--space-2);
    grid-template-columns:
      minmax(264px, min(var(--setup-w, 320px), 36vw))
      8px
      minmax(320px, 1fr)
      8px
      minmax(300px, min(var(--side-w, 384px), 42vw));
    grid-template-areas: 'setup split-left stock split-right side';
  }

  .workspace.setup-collapsed {
    padding-left: var(--space-4);
    grid-template-columns:
      minmax(320px, 1fr)
      8px
      clamp(300px, var(--side-w, 384px), 46vw);
    grid-template-areas: 'stock split-right side';
  }

  .workspace.is-resizing {
    user-select: none;
    cursor: col-resize;
  }

  .pane-splitter {
    display: flex;
    align-items: center;
    justify-content: center;
    cursor: col-resize;
    touch-action: none;
  }

  .pane-splitter.split-left {
    grid-area: split-left;
  }

  .pane-splitter.split-right {
    grid-area: split-right;
  }

  .splitter-line {
    width: 4px;
    height: 48px;
    border-radius: var(--radius-full);
    background: transparent;
    transition: background-color 120ms ease;
  }

  .pane-splitter:hover .splitter-line,
  .pane-splitter:focus-visible .splitter-line,
  .pane-splitter.dragging .splitter-line {
    background: var(--color-action);
  }

  .pane-splitter:focus-visible {
    outline: none;
  }

  .toast {
    position: fixed;
    left: 50%;
    bottom: 22px;
    transform: translateX(-50%);
    z-index: 60;
    padding: 8px 16px;
    border-radius: var(--radius-full);
    background: var(--color-toast);
    color: var(--color-toast-ink);
    font-size: var(--text-caption);
    font-weight: 500;
    box-shadow: var(--shadow-float);
  }
</style>
