<script>
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import LeftRail from './LeftRail.svelte';
  import CenterPane from './CenterPane.svelte';
  import RightPane from './RightPane.svelte';
  import PhotoViewer from './PhotoViewer.svelte';
  import RunSummary from './RunSummary.svelte';
  import CloseDialog from './CloseDialog.svelte';
  import CommandPalette from './CommandPalette.svelte';
  import ContextMenu from './ContextMenu.svelte';
  import { provideContextMenu } from './menu.js';
  import {
    closeWindow,
    exportCsv,
    getFindings,
    getRunDetail,
    getStatus,
    inspectFile,
    listRuns,
    onAuditEvent,
    onCloseAsked,
    onFolderDrop,
    pickFolder,
    revealInExplorer,
    saveSettings,
    scanInventory,
    startRun,
    stopRun,
  } from './bridge.js';
  import { codeLabel, tierLabel } from './format.js';
  import { canPreview, groupByCode, isDrawn } from './summary.js';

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
  // The backup folder could not be read, such as one on a drive that is not connected.
  let inventoryFailed = $state(false);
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

  function setPaneWidth(which, width) {
    if (which === 'left') setupW = Math.round(Math.max(264, Math.min(460, width)));
    else sideW = Math.round(Math.max(300, Math.min(540, width)));
  }

  function savePaneWidths() {
    localStorage.setItem('aa-setup-w', String(setupW));
    localStorage.setItem('aa-side-w', String(sideW));
  }

  function resetPaneWidth(which) {
    setPaneWidth(which, which === 'left' ? 320 : 384);
    savePaneWidths();
  }

  function handleSplitterKey(which, event) {
    if (event.key === 'Home') {
      event.preventDefault();
      resetPaneWidth(which);
      return;
    }
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const step = (event.shiftKey ? 32 : 16) * (event.key === 'ArrowRight' ? 1 : -1);
    setPaneWidth(which, which === 'left' ? setupW + step : sideW - step);
    savePaneWidths();
  }

  let statusFilter = $state('issues');
  let folderFilter = $state('all');
  let codeFilter = $state('');
  let searchQuery = $state('');
  let findings = $state([]);
  let findingsTotal = $state(0);
  let findingsLoading = $state(false);

  let selectedFinding = $state(null);
  let inspectData = $state(null);
  let inspectLoading = $state(false);
  let viewer = $state(null); // { items, index, more }
  let summary = $state(null); // { run, folders, groups, uncounted, pictures }

  // When the last file was finished, to tell a long file or a stalled run.
  let progressAt = $state(0);
  let now = $state(Date.now());
  let quietSecs = $derived(snapshot.running ? Math.max(0, (now - progressAt) / 1000) : 0);
  $effect(() => {
    if (!snapshot.running) return;
    now = Date.now();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  let stopping = $state(false);
  let closing = $state(''); // 'ask', then 'stop' while the audit stops

  let paletteOpen = $state(false);
  let menu = $state(null); // { x, y, items }
  provideContextMenu((x, y, items) => (menu = { x, y, items }));

  let toastMsg = $state('');
  let toastId = $state(0);
  let toastTimer = null;
  let pulseParity = $state(0);

  function showToast(msg) {
    toastMsg = msg;
    toastId++;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toastMsg = ''), 3000);
  }

  function applyTheme(mode) {
    const prefersDark = window.matchMedia('(prefers-color-scheme: dark)').matches;
    const effective = mode === 'dark' || (mode === 'system' && prefersDark) ? 'dark' : 'light';
    document.documentElement.dataset.theme = effective;
  }

  const themes = ['system', 'light', 'dark'];

  function cycleTheme() {
    setTheme(themes[(themes.indexOf(settings.theme || 'system') + 1) % themes.length]);
  }

  async function setTheme(next) {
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
      inventoryFailed = false;
    } catch {
      // What was read before may be of another folder.
      inventory = null;
      selectedFolders = [];
      inventoryFailed = true;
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
    if (runId !== activeRun?.id) codeFilter = '';
    try {
      const data = await getRunDetail(runId);
      activeRun = data.run;
      folderProgress = data.folders || [];
      dropNewLogs();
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
      await loadFindings(findings.length);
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

  const PAGE = 300;
  // The most the backend gives at once.
  const MAX_PAGE = 2000;
  let findingsRequest = 0;

  // Loads the list from its start. count is how many files to show.
  async function loadFindings(count = PAGE) {
    if (!activeRun?.id) return;
    await fetchFindings(0, Math.min(MAX_PAGE, Math.max(PAGE, count)));
  }

  // The next files, once the list is scrolled to its end. During a run new findings
  // move the others along, so the list is read again from its start, only longer.
  async function loadMoreFindings() {
    if (findingsLoading || findings.length >= findingsTotal) return;
    if (!snapshot.running) await fetchFindings(findings.length, PAGE);
    else if (findings.length < MAX_PAGE) await loadFindings(findings.length + PAGE);
  }

  async function fetchFindings(offset, limit) {
    const request = ++findingsRequest;
    findingsLoading = true;
    try {
      const page = await getFindings(activeRun.id, {
        status: statusFilter,
        folder: folderFilter,
        code: codeFilter,
        q: searchQuery,
        limit,
        offset,
      });
      // An answer to an earlier filter may come after this one.
      if (request !== findingsRequest) return;
      const items = page.items || [];
      if (offset) {
        const shown = new Set(findings.map((f) => f.rel_path));
        findings = [...findings, ...items.filter((f) => !shown.has(f.rel_path))];
      } else {
        findings = items;
      }
      findingsTotal = page.total || 0;
    } catch (err) {
      if (request === findingsRequest) showToast(String(err));
    } finally {
      if (request === findingsRequest) findingsLoading = false;
    }
  }

  // Shows the findings that match only what is given.
  function showFindings({ status = 'issues', folder = 'all', code = '' }) {
    summary = null;
    statusFilter = status;
    folderFilter = folder;
    codeFilter = code;
    searchQuery = '';
    loadFindings();
  }

  async function openSummary() {
    const run = activeRun;
    try {
      // The most the backend gives at once, with the errors first.
      const page = await getFindings(run.id, { status: 'issues', limit: MAX_PAGE });
      if (snapshot.running || activeRun?.id !== run.id) return;
      summary = {
        run,
        folders: folderProgress,
        groups: groupByCode(page.items),
        uncounted: page.total - page.items.length,
        pictures: page.items.filter(isDrawn),
      };
    } catch (err) {
      showToast(String(err));
    }
  }

  function openViewer(item) {
    const items = findings.filter(canPreview);
    const index = items.findIndex((f) => f.run_id === item.run_id && f.rel_path === item.rel_path);
    if (index >= 0) {
      viewer = { items, index, more: findingsTotal > findings.length };
    } else if (canPreview(item)) {
      viewer = { items: [item], index: 0, more: false };
    } else {
      showToast('This file has no picture to show');
    }
  }

  // The log has a file's path. Its result may not be saved yet during a run, and
  // then the line itself says enough to inspect it.
  async function openLogFile({ path, message, code, level }) {
    const run_id = activeRun?.id;
    if (!run_id) return;
    let found = findings.find((f) => f.rel_path === path);
    if (!found) {
      const page = await getFindings(run_id, { q: path, limit: 50 }).catch(() => null);
      found = page?.items.find((f) => f.rel_path === path);
    }
    handleSelectFinding(
      found ?? { run_id, rel_path: path, status: level, code, message, media_kind: '', size_bytes: 0 }
    );
  }

  // The last run that ended. A quick one ends before the page hears that it started.
  let endedRunId = '';

  // Many damaged files in a row send many lines at once, so they are added together.
  // The lines that come from the database have ids above zero.
  let lastLogId = 0;
  let newLogs = [];
  let logTimer = null;
  function addLog(line) {
    newLogs.push({ ...line, id: --lastLogId });
    logTimer ??= setTimeout(() => {
      logs = [...logs, ...newLogs].slice(-400);
      dropNewLogs();
    }, 150);
  }

  function dropNewLogs() {
    clearTimeout(logTimer);
    logTimer = null;
    newLogs = [];
  }

  async function handleStartAudit(resumeRunId = null) {
    try {
      // A run that is resumed ends again.
      endedRunId = '';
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
      railOpen = false;
      rightTab = 'log';
      if (run.id === endedRunId) return;
      activeRun = run;
      stopping = false;
      progressAt = Date.now();
      summary = null;
      codeFilter = '';
      logs = [];
      findings = [];
      findingsTotal = 0;
      folderProgress = [];
      recentRuns = await listRuns();
    } catch (err) {
      showToast(String(err));
    }
  }

  async function handleStopAudit() {
    if (stopping) return;
    stopping = true;
    try {
      await stopRun();
    } catch (err) {
      stopping = false;
      showToast(String(err));
    }
  }

  function stopAndClose() {
    if (!snapshot.running) return closeWindow();
    closing = 'stop';
    handleStopAudit();
  }

  async function handleExportCsv(runId, onlyIssues) {
    try {
      const savedPath = await exportCsv(runId, onlyIssues);
      if (savedPath) showToast(`Saved CSV to ${savedPath}`);
    } catch (err) {
      showToast(String(err));
    }
  }

  let inspectRequest = 0;
  async function handleSelectFinding(item) {
    if (selectedFinding?.rel_path === item.rel_path && rightTab === 'inspector' && inspectLoading) {
      return;
    }
    const request = ++inspectRequest;
    selectedFinding = item;
    rightTab = 'inspector';
    inspectLoading = true;
    inspectData = null;
    // Holding an arrow key goes past many files, which are not read on the way.
    await new Promise((done) => setTimeout(done, 120));
    if (request !== inspectRequest) return;
    try {
      const data = await inspectFile(item.run_id, item.rel_path);
      if (request !== inspectRequest) return;
      inspectData = data;
      if (!item.media_kind) {
        selectedFinding = { ...item, media_kind: data.media_kind, size_bytes: data.size_bytes };
      }
    } catch (err) {
      showToast(String(err));
    } finally {
      if (request === inspectRequest) inspectLoading = false;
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

  // Where a file of the run on show is, in full.
  function fullPath(relPath) {
    return `${(activeRun?.target_root ?? '').replace(/[\\/]+$/, '')}\\${relPath}`;
  }

  function filterFolder(name) {
    folderFilter = name;
    loadFindings();
  }

  function fileItems(item) {
    return [
      { label: 'Reveal in Explorer', action: () => handleRevealFile(item) },
      { label: 'Copy path', action: () => copyText(fullPath(item.rel_path), 'Path copied') },
    ];
  }

  const menuAt = (event, items) => {
    event.preventDefault();
    menu = { x: event.clientX, y: event.clientY, items };
  };

  function findingMenu(event, item) {
    menuAt(event, [
      { label: 'Inspect', action: () => handleSelectFinding(item) },
      { label: 'View picture', disabled: !canPreview(item), action: () => openViewer(item) },
      { separator: true },
      ...fileItems(item),
      { separator: true },
      {
        label: `Show only “${codeLabel(item.code)}”`,
        action: () => showFindings({ status: item.status, code: item.code, folder: folderFilter }),
      },
      folderFilter === 'all'
        ? { label: `Show only ${item.folder}`, action: () => filterFolder(item.folder) }
        : { label: 'Show all folders', action: () => filterFolder('all') },
    ]);
  }

  function folderMenu(event, name) {
    const known = inventory?.folders?.some((folder) => folder.name === name);
    menuAt(event, [
      {
        label: 'Show only this folder',
        checked: folderFilter === name,
        action: () => filterFolder(folderFilter === name ? 'all' : name),
      },
      { separator: true },
      {
        label: 'Include in the next audit',
        checked: selectedFolders.includes(name),
        disabled: snapshot.running || !known,
        action: () => toggleFolder(name),
      },
      {
        label: 'Audit only this folder next',
        disabled: snapshot.running || !known,
        action: () => (selectedFolders = [name]),
      },
    ]);
  }

  function logMenu(event, line) {
    const copy = { label: 'Copy line', action: () => copyText(line.entry.message, 'Line copied') };
    if (!line.path) return menuAt(event, [copy]);
    menuAt(event, [
      { label: 'Inspect', action: () => openLogFile({ ...line, level: line.entry.level }) },
      { separator: true },
      ...fileItems({ run_id: activeRun?.id, rel_path: line.path }),
      copy,
    ]);
  }

  function runMenu(event, run) {
    menuAt(event, [
      { label: 'Show this run', action: () => loadRun(run.id) },
      {
        label: 'Summary',
        disabled: snapshot.running || run.status !== 'completed',
        action: async () => {
          await loadRun(run.id);
          openSummary();
        },
      },
      {
        label: 'Resume',
        disabled: snapshot.running || run.status !== 'stopped' || run.checked_files >= run.total_files,
        action: () => handleStartAudit(run.id),
      },
      { separator: true },
      { label: 'Save problems as CSV…', action: () => handleExportCsv(run.id, true) },
      { label: 'Save every file as CSV…', action: () => handleExportCsv(run.id, false) },
    ]);
  }

  function toggleFolder(name) {
    selectedFolders = selectedFolders.includes(name)
      ? selectedFolders.filter((f) => f !== name)
      : [...selectedFolders, name];
  }

  function focusSearch() {
    const input = document.querySelector('.search-input');
    input?.focus();
    input?.select();
  }

  const tiers = [
    ['tier1', 'Structure', 'Ctrl+1'],
    ['tier2', 'Photos + Probes', 'Ctrl+2'],
    ['tier3', 'Deep Video', 'Ctrl+4'],
  ];

  // Everything the window can do, for the palette, in the order of its groups.
  let commands = $derived.by(() => {
    const running = snapshot.running;
    const run = activeRun;
    const canResume = !running && run?.status === 'stopped' && run.checked_files < run.total_files;
    return [
      running
        ? { id: 'stop', group: 'Audit', label: 'Stop the audit', keys: 'Ctrl+.', disabled: stopping, run: handleStopAudit }
        : {
            id: 'start',
            group: 'Audit',
            label: `Start ${tierLabel(selectedTier)}`,
            detail: !inventory
              ? 'Choose a backup folder first'
              : noFolders
                ? 'Choose at least one folder first'
                : folderScope,
            keys: 'Ctrl+Enter',
            disabled: !canStart,
            run: () => handleStartAudit(null),
          },
      ...(canResume
        ? [{ id: 'resume', group: 'Audit', label: 'Resume this audit', run: () => handleStartAudit(run.id) }]
        : []),
      ...tiers.map(([id, label, keys]) => ({
        id,
        group: 'Audit',
        label: `Check depth: ${label}`,
        detail: selectedTier === id ? 'Chosen' : '',
        keys,
        disabled: running,
        run: () => (selectedTier = id),
      })),
      {
        id: 'folder',
        group: 'Audit',
        label: 'Choose the backup folder…',
        detail: settings.target_root,
        disabled: running,
        run: handlePickFolder,
      },
      {
        id: 'refresh',
        group: 'Audit',
        label: 'Read the backup folder again',
        keys: 'F5',
        disabled: running || !settings.target_root,
        run: () => handleRefreshInventory(settings.target_root),
      },
      {
        id: 'summary',
        group: 'Results',
        label: 'Open the summary',
        disabled: running || run?.status !== 'completed',
        run: openSummary,
      },
      ...[
        ['issues', 'Show everything that needs a look'],
        ['error', 'Show errors'],
        ['unverified', 'Show files not fully checked'],
        ['warn', 'Show warnings'],
        ['ok', 'Show healthy files'],
        ['all', 'Show every file'],
      ].map(([status, label]) => ({
        id: `show-${status}`,
        group: 'Results',
        label,
        disabled: !run,
        run: () => showFindings({ status }),
      })),
      { id: 'search', group: 'Results', label: 'Search the files', keys: 'Ctrl+F', run: focusSearch },
      {
        id: 'csv-issues',
        group: 'Results',
        label: 'Save problems as CSV…',
        disabled: running || !run,
        run: () => handleExportCsv(run.id, true),
      },
      {
        id: 'csv-all',
        group: 'Results',
        label: 'Save every file as CSV…',
        disabled: running || !run,
        run: () => handleExportCsv(run.id, false),
      },
      {
        id: 'options',
        group: 'Window',
        label: railOpen ? 'Hide audit options' : 'Show audit options',
        keys: 'Ctrl+B',
        run: () => (railOpen = !railOpen),
      },
      ...[
        ['log', 'Log'],
        ['inspector', 'Inspector'],
        ['history', 'History'],
      ].map(([id, label]) => ({
        id: `tab-${id}`,
        group: 'Window',
        label: `Go to ${label}`,
        keys: id === (rightTab === 'log' ? 'inspector' : 'log') ? 'Ctrl+3' : '',
        run: () => (rightTab = id),
      })),
      ...themes.map((theme) => ({
        id: `theme-${theme}`,
        group: 'Window',
        label: theme === 'system' ? 'Theme: same as Windows' : `Theme: ${theme}`,
        detail: settings.theme === theme ? 'Chosen' : '',
        run: () => setTheme(theme),
      })),
    ];
  });

  // The web view's own menu has only its commands, such as Reload. A field and
  // chosen text keep it, for Copy and Paste.
  function handleContextMenu(event) {
    if (!event.target.closest?.('input') && !window.getSelection()?.toString()) event.preventDefault();
  }

  function startResize(which, e) {
    if (e.button !== 0) return;
    e.preventDefault();
    resizing = which;
    const startX = e.clientX;
    const startVal = which === 'left' ? setupW : sideW;

    function onMove(ev) {
      const dx = ev.clientX - startX;
      setPaneWidth(which, which === 'left' ? startVal + dx : startVal - dx);
    }
    function onUp() {
      resizing = '';
      savePaneWidths();
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
    }
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
  }

  function handleKeydown(e) {
    // The web view would load the page again.
    if (e.key === 'F5') {
      e.preventDefault();
      const free = !menu && !document.querySelector('dialog[open]');
      if (free && !snapshot.running && !inventoryLoading && settings.target_root) {
        handleRefreshInventory(settings.target_root);
      }
      return;
    }
    // The shortcuts are for the window, not for a dialog over it.
    if (menu || document.querySelector('dialog[open]')) return;
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      paletteOpen = true;
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'f') {
      e.preventDefault();
      focusSearch();
    } else if ((e.ctrlKey || e.metaKey) && e.key === '.' && snapshot.running) {
      e.preventDefault();
      handleStopAudit();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'b') {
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
    } else if ((e.ctrlKey || e.metaKey) && e.key === 'Enter' && !snapshot.running && canStart) {
      e.preventDefault();
      handleStartAudit(null);
    }
  }

  let allFolders = $derived(selectedFolders.length === (inventory?.folders?.length ?? 0));
  let noFolders = $derived(!allFolders && selectedFolders.length === 0);
  let canStart = $derived(Boolean(inventory) && !inventoryLoading && !noFolders);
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
    let unlistenClose = null;

    onAuditEvent(async (msg) => {
      if (msg.type === 'progress') {
        if (msg.snapshot.checked_files !== snapshot.checked_files || !snapshot.running) {
          progressAt = Date.now();
        }
        snapshot = msg.snapshot;
        if (msg.snapshot.running) {
          pulseParity = pulseParity === 1 ? 2 : 1;
          scheduleFindingsRefresh();
        }
      } else if (msg.type === 'log') {
        addLog(msg);
      } else if (msg.type === 'finding') {
        scheduleFindingsRefresh();
      } else if (msg.type === 'run_finished') {
        endedRunId = msg.run_id;
        stopping = false;
        if (closing === 'stop') return closeWindow();
        closing = '';
        recentRuns = await listRuns();
        if (msg.run_id) await loadRun(msg.run_id);
        if (msg.status === 'completed' && activeRun?.id === msg.run_id) {
          await openSummary();
          return;
        }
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

    onCloseAsked(() => (closing ||= 'ask')).then((fn) => (unlistenClose = fn));

    onFolderDrop(
      (hover) => (dropActive = hover),
      async (folderPath) => {
        if (snapshot.running) return;
        await handleSaveSettings({ ...settings, target_root: folderPath });
        await handleRefreshInventory(folderPath);
        if (inventory) showToast(`Backup folder set: ${folderPath}`);
      }
    ).then((fn) => (unlistenDrop = fn));

    const media = window.matchMedia('(prefers-color-scheme: dark)');
    const onScheme = () => settings.theme === 'system' && applyTheme('system');
    media.addEventListener('change', onScheme);

    return () => {
      if (unlistenAudit) unlistenAudit();
      if (unlistenDrop) unlistenDrop();
      if (unlistenClose) unlistenClose();
      media.removeEventListener('change', onScheme);
    };
  });
</script>

<svelte:window onkeydown={handleKeydown} oncontextmenu={handleContextMenu} />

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
        {#each tiers as [id, label, keys] (id)}
          <button
            type="button"
            role="radio"
            aria-checked={selectedTier === id}
            class={[selectedTier === id && 'selected']}
            title={`${label} (${keys})`}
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
            {stopping ? 'Stopping…' : 'Auditing'}
          {:else if activeRun}
            {{ completed: 'Finished', stopped: 'Paused' }[activeRun.status] ?? 'Not finished'}
          {:else}
            Idle
          {/if}
        </span>
      </div>

      <button
        type="button"
        class="palette-trigger"
        title="Command palette (Ctrl+K)"
        aria-label="Command palette"
        onclick={() => (paletteOpen = true)}
      >
        <Icon name="search" size={18} />
        <kbd>Ctrl+K</kbd>
      </button>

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
        onToggleFolder={toggleFolder}
        onSelectAllFolders={() => (selectedFolders = (inventory?.folders || []).map((f) => f.name))}
        onClearFolders={() => (selectedFolders = [])}
      />
      <button
        type="button"
        class={['pane-splitter', 'split-left', resizing === 'left' && 'dragging']}
        aria-label="Resize the options (Left and Right arrows resize, Home resets)"
        title="Drag to resize · Double-click to reset"
        onpointerdown={(e) => startResize('left', e)}
        ondblclick={() => resetPaneWidth('left')}
        onkeydown={(e) => handleSplitterKey('left', e)}
      >
        <span class="splitter-line"></span>
      </button>
    {/if}

    <CenterPane
      {inventory}
      {inventoryLoading}
      {inventoryFailed}
      targetRoot={settings.target_root}
      {tools}
      {canStart}
      onPickFolder={handlePickFolder}
      onRefreshInventory={() => handleRefreshInventory(settings.target_root)}
      onLoadMore={loadMoreFindings}
      {activeRun}
      {snapshot}
      {stopping}
      {folderProgress}
      {findings}
      {findingsTotal}
      {findingsLoading}
      {selectedTier}
      {selectedFolders}
      {folderScope}
      {selectedFinding}
      {statusFilter}
      {folderFilter}
      {searchQuery}
      {codeFilter}
      onStartAudit={() => handleStartAudit(null)}
      onResumeAudit={(id) => handleStartAudit(id)}
      onStopAudit={handleStopAudit}
      onExportCsv={handleExportCsv}
      onSelectFinding={handleSelectFinding}
      onOpenPreview={openViewer}
      onFindingMenu={findingMenu}
      onFolderMenu={folderMenu}
      onClearCode={() => {
        codeFilter = '';
        loadFindings();
      }}
      onChangeStatusFilter={(s) => {
        statusFilter = s;
        codeFilter = '';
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
      aria-label="Resize the side pane (Left and Right arrows resize, Home resets)"
      title="Drag to resize · Double-click to reset"
      onpointerdown={(e) => startResize('right', e)}
      ondblclick={() => resetPaneWidth('right')}
      onkeydown={(e) => handleSplitterKey('right', e)}
    >
      <span class="splitter-line"></span>
    </button>

    <RightPane
      activeTab={rightTab}
      {snapshot}
      {quietSecs}
      {stopping}
      {activeRun}
      {logs}
      {selectedFinding}
      {inspectData}
      {inspectLoading}
      {recentRuns}
      onChangeTab={(t) => (rightTab = t)}
      onSelectRun={loadRun}
      onResumeRun={(id) => handleStartAudit(id)}
      onOpenPreview={openViewer}
      onOpenLogFile={openLogFile}
      onShowFindings={(status) => showFindings({ status })}
      onShowSummary={openSummary}
      onLogMenu={logMenu}
      onRunMenu={runMenu}
      onRevealFile={handleRevealFile}
      onCopyText={copyText}
    />
  </div>

  <!-- A run that ends while the viewer is open shows its summary after it. -->
  {#if summary && (!viewer || viewer.overSummary)}
    <RunSummary
      {...summary}
      onView={(items, index) => (viewer = { items, index, more: false, overSummary: true })}
      onShowCode={(group) => showFindings(group)}
      onShowFolder={(folder) => showFindings({ folder })}
      onShowIssues={() => showFindings({})}
      onExport={() => handleExportCsv(summary.run.id, false)}
      onClose={() => (summary = null)}
    />
  {/if}

  {#if viewer}
    <PhotoViewer
      items={viewer.items}
      bind:index={viewer.index}
      more={viewer.more}
      onReveal={handleRevealFile}
      onCopyPath={(item) => copyText(fullPath(item.rel_path), 'Path copied')}
      onClose={() => (viewer = null)}
    />
  {/if}

  {#if closing}
    <CloseDialog
      stopping={closing === 'stop'}
      onStop={stopAndClose}
      onForce={closeWindow}
      onKeep={() => (closing = '')}
    />
  {/if}

  {#if paletteOpen}
    <CommandPalette {commands} onClose={() => (paletteOpen = false)} />
  {/if}

  {#if menu}
    <ContextMenu {...menu} onClose={() => (menu = null)} />
  {/if}

  <!-- A popover, so that it is over the dialogs as well. -->
  {#key toastId}
    {#if toastMsg}
      <div class="toast" role="status" popover="manual" {@attach (el) => el.showPopover()}>
        {toastMsg}
      </div>
    {/if}
  {/key}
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

  .palette-trigger {
    display: inline-flex;
    align-items: center;
    gap: var(--space-2);
    height: var(--control);
    padding: 0 var(--space-2);
    border-radius: var(--radius-button);
    color: var(--color-muted);
    transition:
      background-color 140ms var(--ease-move),
      border-radius var(--spring-fast);
  }

  .palette-trigger:hover {
    background: var(--color-hover);
    color: var(--color-ink);
  }

  .palette-trigger:active {
    border-radius: var(--radius-pressed);
  }

  @media (max-width: 1100px) {
    .palette-trigger kbd {
      display: none;
    }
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
    inset: auto auto 22px 50%;
    transform: translateX(-50%);
    margin: 0;
    border: 0;
    animation: enter-up 150ms cubic-bezier(0, 0, 0, 1);
    padding: 8px 16px;
    border-radius: var(--radius-full);
    background: var(--color-toast);
    color: var(--color-toast-ink);
    font-size: var(--text-caption);
    font-weight: 500;
    box-shadow: var(--shadow-float);
  }
</style>
