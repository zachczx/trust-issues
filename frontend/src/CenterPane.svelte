<script>
  import Icon from './Icon.svelte';
  import { codeLabel, formatBytes, formatNumber, statusLabel, tierLabel } from './format.js';
  import { verdict } from './summary.js';

  let {
    inventory,
    inventoryLoading,
    inventoryFailed,
    targetRoot,
    tools,
    canStart,
    onPickFolder,
    onRefreshInventory,
    onLoadMore,
    activeRun,
    snapshot,
    stopping,
    folderProgress,
    findings,
    findingsTotal,
    findingsLoading,
    selectedTier,
    selectedFolders,
    folderScope,
    selectedFinding,
    statusFilter,
    folderFilter,
    searchQuery,
    codeFilter,
    onClearCode,
    onFindingMenu,
    onFolderMenu,
    onStartAudit,
    onResumeAudit,
    onStopAudit,
    onExportCsv,
    onSelectFinding,
    onOpenPreview,
    onChangeStatusFilter,
    onChangeFolderFilter,
    onChangeSearch,
  } = $props();

  let running = $derived(snapshot?.running ?? false);
  let activeIsThisRun = $derived(running && snapshot?.run_id === activeRun?.id);

  let checkedCount = $derived(
    activeIsThisRun ? (snapshot?.checked_files ?? 0) : (activeRun?.checked_files ?? 0)
  );
  let totalCount = $derived(
    activeIsThisRun
      ? (snapshot?.total_files ?? 0)
      : (activeRun?.total_files ?? inventory?.total_files ?? 0)
  );
  let errorCount = $derived(
    activeIsThisRun ? (snapshot?.error_count ?? 0) : (activeRun?.error_count ?? 0)
  );
  let warnCount = $derived(
    activeIsThisRun ? (snapshot?.warn_count ?? 0) : (activeRun?.warn_count ?? 0)
  );
  let okCount = $derived(
    activeIsThisRun ? (snapshot?.ok_count ?? 0) : (activeRun?.ok_count ?? 0)
  );
  let unverifiedCount = $derived(
    activeIsThisRun ? (snapshot?.unverified_count ?? 0) : (activeRun?.unverified_count ?? 0)
  );
  let issueCount = $derived(errorCount + warnCount + unverifiedCount);
  // A run that did not get to its end says so, whatever it found before that.
  let paused = $derived(!running && activeRun && activeRun.status !== 'completed');

  let canResume = $derived(
    !running &&
      activeRun &&
      activeRun.status === 'stopped' &&
      activeRun.checked_files < activeRun.total_files
  );

  let folderCards = $derived.by(() => {
    const progMap = new Map((folderProgress || []).map((p) => [p.folder, p]));
    const invFolders = inventory?.folders || [];
    if (invFolders.length > 0) {
      return invFolders.map((f) => {
        const p = progMap.get(f.name);
        return {
          name: f.name,
          total: f.total_files,
          bytes: f.total_bytes,
          checked: p?.checked ?? 0,
          ok: p?.ok_count ?? 0,
          warn: p?.warn_count ?? 0,
          error: p?.error_count ?? 0,
          unverified: p?.unverified_count ?? 0,
          included: selectedFolders.includes(f.name),
          pct: f.total_files > 0 ? Math.min(100, ((p?.checked ?? 0) / f.total_files) * 100) : 0,
        };
      });
    }
    return (folderProgress || []).map((p) => ({
      name: p.folder,
      total: p.checked,
      bytes: p.bytes_scanned,
      checked: p.checked,
      ok: p.ok_count,
      warn: p.warn_count,
      error: p.error_count,
      unverified: p.unverified_count,
      included: true,
      pct: 100,
    }));
  });

  // The folders with something to look at come first, but not during a run, when
  // they would move about.
  let sortedCards = $derived.by(() => {
    if (running) return folderCards;
    const weight = (card) => (card.error ? 3 : card.unverified ? 2 : card.warn ? 1 : 0);
    return [...folderCards].sort((a, b) => weight(b) - weight(a));
  });

  let result = $derived(!running && activeRun ? verdict(activeRun) : null);

  let tileState = $derived.by(() => {
    if (result) return result.tone;
    if (!running) return 'idle';
    if (errorCount > 0) return 'error';
    return unverifiedCount > 0 || warnCount > 0 ? 'warn' : 'running';
  });

  let headlineText = $derived.by(() => {
    if (running) {
      return `Auditing ${formatNumber(checkedCount)} of ${formatNumber(totalCount)}`;
    }
    if (result) return result.text;
    if (inventoryLoading) return 'Reading archive…';
    if (needsFolder) return 'Choose a backup folder';
    if (inventoryFailed) return 'Backup folder not found';
    if (inventory) return `${formatNumber(inventory.total_files)} files ready`;
    return 'Ready to audit';
  });

  // One row takes the Tab key: the selected one, or else the first.
  let tabRow = $derived(
    Math.max(0, findings.findIndex((item) => item.rel_path === selectedFinding?.rel_path))
  );

  // Arrow keys go from file to file, Enter or Space opens the viewer.
  function handleRowKey(event, index) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onOpenPreview(findings[index]);
      return;
    }
    const last = findings.length - 1;
    const next = {
      ArrowDown: Math.min(last, index + 1),
      ArrowUp: Math.max(0, index - 1),
      PageDown: Math.min(last, index + 10),
      PageUp: Math.max(0, index - 10),
      Home: 0,
      End: last,
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const row = event.currentTarget.parentElement.children[next];
    row.focus({ preventScroll: true });
    row.scrollIntoView({ block: 'nearest' });
    onSelectFinding(findings[next]);
  }

  // The kinds of problem, each a link to its files. The headline has the first already.
  let kinds = $derived(
    [
      ['error', errorCount, errorCount === 1 ? 'error' : 'errors'],
      ['unverified', unverifiedCount, 'not fully checked'],
      ['warn', warnCount, warnCount === 1 ? 'warning' : 'warnings'],
    ].filter(([, count]) => count > 0)
  );

  // A path as its folder and its name, since the name is what has to stay readable.
  function splitPath(path) {
    const at = path.lastIndexOf('\\') + 1;
    return [path.slice(0, Math.max(0, at - 1)), path.slice(at)];
  }

  // What has to be seen to before an audit, if anything.
  let needsFolder = $derived(!targetRoot && !running);

  // Files the chosen depth can only half check, because a tool is not installed. The
  // app itself reads these picture formats, and it opens the others with ImageMagick.
  const OWN_FORMATS = new Set(
    '.jpg .jpeg .jpe .jfif .jif .mpo .insp .png .apng .gif .tif .tiff .webp .bmp .dib .tga .ico .pnm .ppm .pgm .pbm .pam'.split(' ')
  );
  let toolsDismissed = $state(false);
  let toolGap = $derived.by(() => {
    if (running || !inventory || !tools || selectedTier === 'tier1') return null;
    let videos = 0;
    let photos = 0;
    for (const { ext, media_kind, count } of inventory.extensions) {
      if (media_kind === 'video' && !(tools.ffmpeg && tools.ffprobe)) videos += count;
      const viaFfmpeg = tools.ffmpeg && /^\.(hei|hif|avif)/.test(ext);
      if (media_kind === 'photo' && !tools.magick && !viaFfmpeg && !OWN_FORMATS.has(ext)) photos += count;
    }
    if (!videos && !photos) return null;
    const amount = (count, one) => `${formatNumber(count)} ${one}${count === 1 ? '' : 's'}`;
    return {
      names: [videos && 'FFmpeg', photos && 'ImageMagick'].filter(Boolean).join(' and '),
      files: [videos && amount(videos, 'video'), photos && amount(photos, 'photo')]
        .filter(Boolean)
        .join(' and '),
    };
  });

  let tableWrap = $state(null);
  // Another filter starts at the top of its list.
  $effect(() => {
    void [statusFilter, folderFilter, codeFilter, searchQuery, activeRun?.id];
    if (tableWrap) tableWrap.scrollTop = 0;
  });

  // Asks for more files when the end of the list is nearly in view. It is made again
  // for each longer list, so a short pane fills up.
  function nearEnd(element) {
    void findings.length;
    const observer = new IntersectionObserver(
      ([entry]) => entry.isIntersecting && onLoadMore(),
      { root: tableWrap, rootMargin: '600px' }
    );
    observer.observe(element);
    return () => observer.disconnect();
  }

  let subtitleText = $derived.by(() => {
    if (running) {
      return `${tierLabel(snapshot?.tier || selectedTier)} · ${folderScope}`;
    }
    if (activeRun) {
      if (activeRun.notes) return activeRun.notes;
      const stopped =
        paused && errorCount > 0
          ? `Paused at ${formatNumber(checkedCount)} of ${formatNumber(totalCount)} · `
          : '';
      return `${stopped}${tierLabel(activeRun.tier)} · ${formatNumber(okCount)} healthy · ${formatBytes(activeRun.bytes_scanned)}`;
    }
    if (inventory) {
      return `${formatBytes(inventory.total_bytes)} across ${inventory.folders.length} folders · ${folderScope}`;
    }
    return needsFolder ? 'Nothing in it is ever changed.' : targetRoot;
  });
</script>

<main class="stock-pane">
  <div class="headline">
    <span class="headline-badge" data-state={tileState} aria-hidden="true">
      {#if tileState === 'settled'}
        <span class="tick-spring"><Icon name="check" size={30} /></span>
      {:else if tileState === 'error'}
        <span class="tally-num tabular">{errorCount > 999 ? '999+' : errorCount}</span>
      {:else if tileState === 'warn'}
        <span class="tally-num tabular">{(unverifiedCount || warnCount) > 999 ? '999+' : unverifiedCount || warnCount}</span>
      {:else if tileState === 'running'}
        <span class="tally-pct tabular">
          {totalCount > 0 ? Math.min(99, Math.round((checkedCount / totalCount) * 100)) : 0}%
        </span>
      {:else}
        <Icon name="shield" size={26} />
      {/if}
    </span>

    <div class="headline-text">
      <h1 class="tabular">{headlineText}</h1>
      <p>{subtitleText}</p>
      {#if kinds.length}
        <div class="headline-links tabular">
          {#each kinds as [status, count, label] (status)}
            <button
              type="button"
              aria-pressed={statusFilter === status}
              onclick={() => onChangeStatusFilter(status)}
            >
              {formatNumber(count)} {label}
            </button>
          {/each}
        </div>
      {/if}
    </div>

    {#if !needsFolder || activeRun}
    <div class="headline-action">
      <div class="action-buttons">
        {#if running}
          <button class="button stop" type="button" disabled={stopping} onclick={onStopAudit}>
            <Icon name="stop" size={18} />
            {stopping ? 'Stopping…' : 'Stop audit'}
          </button>
        {:else if canResume}
          <button class="button primary" type="button" onclick={() => onResumeAudit(activeRun.id)}>
            <Icon name="play" size={18} />
            Resume audit
          </button>
          <button class="button secondary" type="button" onclick={onStartAudit}>New run</button>
        {:else}
          <button
            class="button primary"
            type="button"
            disabled={!canStart}
            onclick={onStartAudit}
          >
            <Icon name="play" size={18} />
            Start {selectedTier === 'tier1' ? 'Tier 1' : selectedTier === 'tier2' ? 'Tier 2' : 'Tier 3'}
          </button>
        {/if}

        {#if activeRun && !running}
          <button
            class="button secondary"
            type="button"
            onclick={() => onExportCsv(activeRun.id, statusFilter !== 'all')}
            title="Save CSV report off your backup drive"
          >
            <Icon name="download" size={16} />
            <span class="csv-label">CSV</span>
          </button>
        {/if}
      </div>
      {#if !running && inventory}
        <span class="headline-note">
          <span class="next-tier">{tierLabel(selectedTier)}</span>
          <kbd>Ctrl+Enter</kbd>
        </span>
      {/if}
    </div>
    {/if}
  </div>

  {#if inventoryFailed && !inventoryLoading && !running}
    <div class="blocker" role="status">
      <h2>The backup folder can’t be opened</h2>
      <p>
        <span class="blocker-path">{targetRoot}</span> is not there. If it is on a drive that is
        not connected, connect it and try again.
      </p>
      <div class="blocker-actions">
        <button class="button secondary" type="button" onclick={onRefreshInventory}>Try again</button>
        <button class="link-button" type="button" onclick={onPickFolder}>Choose another folder…</button>
      </div>
    </div>
  {:else if toolGap && !toolsDismissed}
    <div class="blocker" role="status">
      <h2>{toolGap.files} can’t be fully checked</h2>
      <p>
        {toolGap.names} {toolGap.names.includes(' and ') ? 'are' : 'is'} not installed, so this
        depth lists them as Not fully checked. Install {toolGap.names.includes(' and ') ? 'them' : 'it'},
        then reopen the app.
      </p>
      <div class="blocker-actions">
        <button class="link-button" type="button" onclick={() => (toolsDismissed = true)}>Dismiss</button>
      </div>
    </div>
  {/if}

  {#if folderCards.length > 0}
    <section class="folders-section" aria-label="Archive folders">
      <div class="section-bar">
        <h2>Archive folders</h2>
        {#if folderFilter !== 'all'}
          <button class="button secondary compact clear-btn" type="button" onclick={() => onChangeFolderFilter('all')}>
            Showing {folderFilter} ×
          </button>
        {:else if activeRun}
          <span class="section-hint">Click a folder to filter findings</span>
        {/if}
      </div>

      <div class="folder-grid">
        {#each sortedCards as card (card.name)}
          {const problems = $derived(card.error + card.unverified + card.warn)}
          <button
            type="button"
            class={['folder-card', folderFilter === card.name && 'active', !card.included && 'left-out']}
            aria-pressed={folderFilter === card.name}
            title={card.included ? card.name : `${card.name} (not in the next audit)`}
            onclick={() => onChangeFolderFilter(folderFilter === card.name ? 'all' : card.name)}
            oncontextmenu={(event) => onFolderMenu(event, card.name)}
          >
            <div class="fc-top">
              <span class="fc-name">{card.name}</span>
              {#if problems}
                <span
                  class={['fc-badge tabular', card.error ? 'err' : 'warn']}
                  title={`${card.error} errors, ${card.unverified} not fully checked, ${card.warn} warnings`}
                >
                  {formatNumber(card.error || card.unverified || card.warn)}
                </span>
              {:else if card.checked > 0 && card.checked >= card.total}
                <span class="fc-badge ok" title="Nothing found"><Icon name="check" size={13} /></span>
              {/if}
            </div>
            <div class="fc-stats tabular">
              <span>{formatNumber(card.total)} {card.total === 1 ? 'file' : 'files'}</span>
              <span>{formatBytes(card.bytes)}</span>
            </div>
            <div class="fc-bar" aria-hidden="true">
              {#each [['ok', card.ok], ['warn', card.unverified + card.warn], ['error', card.error]] as [kind, count] (kind)}
                {#if count}
                  <span
                    data-kind={kind}
                    style:width={`${(count / Math.max(card.total, card.checked)) * 100}%`}
                  ></span>
                {/if}
              {/each}
            </div>
          </button>
        {/each}
      </div>
    </section>
  {/if}

  <section class="findings-section" aria-label="Audit findings">
    {#if activeRun || running}
    <div class="filter-bar">
      <div class="filter-pills" role="tablist" aria-label="Filter findings by status">
        {#each [
          ['issues', `Issues (${formatNumber(issueCount)})`],
          ['error', `Errors (${formatNumber(errorCount)})`, errorCount],
          ['unverified', `Not fully checked (${formatNumber(unverifiedCount)})`, unverifiedCount],
          ['warn', `Warnings (${formatNumber(warnCount)})`, warnCount],
          ['ok', `Healthy (${formatNumber(okCount)})`, okCount],
          ['all', 'All'],
        ].filter(([key, , count]) => count !== 0 || statusFilter === key) as [key, label] (key)}
          <button
            type="button"
            class={['seg-pill', statusFilter === key && 'chosen']}
            onclick={() => onChangeStatusFilter(key)}
          >
            {label}
          </button>
        {/each}
      </div>

      {#if codeFilter}
        <button class="button secondary compact clear-btn" type="button" onclick={onClearCode}>
          Showing {codeLabel(codeFilter)} ×
        </button>
      {/if}

      <div class="search-wrap">
        <Icon name="search" size={16} />
        <input
          class="search-input"
          type="search"
          placeholder="Filter path, check, or error…"
          value={searchQuery}
          oninput={(e) => onChangeSearch(e.currentTarget.value)}
        />
      </div>
    </div>
    {/if}

    <div class="table-wrap" bind:this={tableWrap}>
      {#if needsFolder && !activeRun}
        <div class="empty-state">
          <p class="empty-title">Where is your backup?</p>
          <p class="empty-sub">
            Choose the folder with your photos and videos, or drop it anywhere on this window.
            Files are only read.
          </p>
          <button class="button primary empty-action" type="button" onclick={onPickFolder}>
            <Icon name="folder" size={18} />
            Choose folder…
          </button>
        </div>
      {:else if !activeRun && !running}
        <div class="empty-state">
          <p class="empty-title">No audit yet</p>
          <dl class="depths">
            <dt>Structure</dt>
            <dd>Finds empty, cut-off and mislabelled files. The quickest.</dd>
            <dt>Photos + Probes</dt>
            <dd>Also opens every photo in full, and the start and end of every video.</dd>
            <dt>Deep Video</dt>
            <dd>Also plays every video to its end. This can take hours.</dd>
          </dl>
        </div>
      {:else if findingsLoading && findings.length === 0}
        <div class="empty-state">
          <p class="empty-sub">Loading findings…</p>
        </div>
      {:else if findings.length === 0}
        <div class="empty-state">
          <p class="empty-title">
            {statusFilter === 'issues' || statusFilter === 'error'
              ? 'No issues matching this filter'
              : 'No files matching this filter'}
          </p>
          <p class="empty-sub">
            {running
              ? 'Checking files read-only — any warnings or errors will surface here live.'
              : 'Switch filters above to inspect healthy files or another folder.'}
          </p>
        </div>
      {:else}
        <table class="findings-table">
          <thead>
            <tr>
              <th class="status-col">Status</th>
              <th class="check-col">Check</th>
              <th>File</th>
              <th class="size-cell">Size</th>
              <th class="msg-cell">Detail</th>
            </tr>
          </thead>
          <tbody>
            {#each findings as item, index (item.rel_path)}
              <tr
                class={[selectedFinding?.rel_path === item.rel_path && 'selected']}
                tabindex={index === tabRow ? 0 : -1}
                onclick={() => onSelectFinding(item)}
                onkeydown={(event) => handleRowKey(event, index)}
                ondblclick={() => onOpenPreview(item)}
                oncontextmenu={(event) => onFindingMenu(event, item)}
              >
                <td class="status-cell">
                  <span class={`pill pill-${item.status}`}>
                    {statusLabel(item.status)}
                  </span>
                </td>
                <td class="code-cell" title={item.message}>{codeLabel(item.code)}</td>
                <td class="path-cell" title={item.rel_path}>
                  <div class="path-line">
                    <span class="file-kind">
                      <Icon name={item.media_kind === 'video' ? 'video' : 'image'} size={15} />
                    </span>
                    <span class="path-text name">{splitPath(item.rel_path)[1]}</span>
                    <span class="path-text dir">{splitPath(item.rel_path)[0]}</span>
                  </div>
                </td>
                <td class="size-cell tabular">{formatBytes(item.size_bytes)}</td>
                <td class="msg-cell" title={item.message}>{item.message}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if findingsTotal > findings.length}
          <div class="table-footer tabular" {@attach nearEnd}>
            <span>Showing {formatNumber(findings.length)} of {formatNumber(findingsTotal)}</span>
            {#if running && findings.length >= 2000}
              <span>The rest can be shown once the audit ends.</span>
            {:else}
              <button class="link-button" type="button" disabled={findingsLoading} onclick={onLoadMore}>
                {findingsLoading ? 'Loading…' : 'Show more'}
              </button>
            {/if}
          </div>
        {/if}
      {/if}
    </div>
  </section>
</main>

<style>
  .stock-pane {
    container: stock / inline-size;
    grid-area: stock;
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    padding: var(--space-5) var(--space-6) var(--space-4);
    border: 1px solid var(--color-edge);
    border-radius: var(--radius-pane);
    background: var(--color-paper);
    box-shadow: var(--shadow-sheet);
    min-width: 0;
    min-height: 0;
    overflow: hidden auto;
    scrollbar-color: var(--color-rule) transparent;
  }

  .headline {
    display: flex;
    align-items: center;
    gap: var(--space-2) var(--space-4);
    flex: none;
  }

  .headline-badge {
    min-width: 68px;
    height: 68px;
    padding: 0 var(--space-2);
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--radius-card);
    border: 1.5px solid var(--color-rule);
    background: transparent;
    color: var(--color-muted);
    font-variation-settings: var(--font-round);
    transition: background-color 180ms var(--ease-move), border-color 180ms var(--ease-move);
  }

  .headline-badge[data-state='settled'] {
    border-color: transparent;
    background: var(--color-saved);
    color: var(--color-success);
  }

  .headline-badge[data-state='warn'] {
    border-color: transparent;
    background: var(--color-tally);
    color: var(--color-tally-ink);
  }

  .headline-badge[data-state='error'] {
    border-color: transparent;
    background: var(--color-error-surface);
    color: var(--color-error-ink);
  }

  .headline-badge[data-state='running'] {
    border-color: transparent;
    background: var(--color-run);
    color: var(--color-run-ink);
  }

  .tick-spring {
    display: inline-flex;
    animation: badge-tick var(--spring);
  }

  .tally-num {
    font-size: 28px;
    font-weight: 500;
    line-height: 1;
  }

  .tally-pct {
    font-size: 20px;
    font-weight: 500;
  }

  .headline-text {
    flex: 1;
    min-width: 0;
  }

  .headline-text h1 {
    margin: 0;
    font-size: var(--text-hero);
    line-height: 40px;
    font-variation-settings: var(--font-round);
    letter-spacing: -0.01em;
  }

  .headline-text p {
    margin: 0;
    color: var(--color-muted);
  }

  .headline-links {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
  }

  .headline-links button {
    min-height: 24px;
    color: var(--color-action);
    font-weight: 500;
  }

  .headline-links button:hover,
  .headline-links button[aria-pressed='true'] {
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  .headline-action .button {
    min-height: 40px;
    font-size: var(--text-body);
    line-height: 20px;
  }

  .headline-action {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    gap: 4px;
    flex: none;
  }

  .action-buttons {
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }

  .headline-note {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--text-caption);
    line-height: 16px;
    color: var(--color-subtle);
  }

  .folders-section {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    flex: none;
  }

  .section-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 28px;
  }

  .section-bar h2 {
    margin: 0;
    font-size: var(--text-card);
    line-height: 24px;
  }

  .section-hint {
    font-size: var(--text-caption);
    color: var(--color-subtle);
  }

  .clear-btn {
    min-height: 26px;
    font-size: var(--text-caption);
  }

  /* An archive can have many folders, and the files need the room. */
  .folder-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: var(--space-2);
    max-height: 176px;
    overflow-y: auto;
    scrollbar-color: var(--color-rule) transparent;
  }

  .folder-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 9px 11px;
    border: 1px solid var(--color-edge);
    border-radius: var(--radius-card);
    background: var(--color-sheet);
    text-align: left;
    transition: background-color 140ms var(--ease-move);
  }

  .folder-card:hover {
    background: var(--color-inset);
  }

  .folder-card.active {
    border-color: transparent;
    box-shadow: inset 0 0 0 2px var(--color-action);
  }

  .folder-card.left-out {
    border-style: dashed;
    background: transparent;
  }

  .left-out .fc-name {
    color: var(--color-subtle);
  }

  .fc-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }

  .fc-name {
    overflow: hidden;
    color: var(--color-ink);
    font-weight: 500;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .fc-badge {
    display: inline-flex;
    flex: none;
    align-items: center;
    justify-content: center;
    min-width: 20px;
    height: 20px;
    padding: 0 6px;
    border-radius: var(--radius-full);
    font-size: var(--text-caption);
    font-weight: 500;
  }

  .fc-badge.ok {
    padding: 0;
    background: var(--color-saved);
    color: var(--color-success);
  }

  .fc-badge.warn {
    background: var(--color-alert-fill);
    color: var(--color-alert-fill-ink);
  }

  .fc-badge.err {
    background: var(--color-error-surface);
    color: var(--color-error-ink);
  }

  .fc-stats {
    display: flex;
    justify-content: space-between;
    font-size: var(--text-caption);
    color: var(--color-subtle);
  }

  .fc-bar {
    display: flex;
    gap: 1px;
    height: 4px;
    border-radius: var(--radius-full);
    background: color-mix(in srgb, var(--color-ink) 10%, transparent);
    overflow: hidden;
  }

  .fc-bar span {
    min-width: 3px;
    background: var(--color-action);
    transition: width 180ms var(--ease-move);
  }

  .fc-bar [data-kind='warn'] {
    background: var(--color-tally);
  }

  .fc-bar [data-kind='error'] {
    background: var(--color-error);
  }

  .findings-section {
    flex: 1 0 280px;
    min-height: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .filter-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
    flex-wrap: wrap;
  }

  .filter-pills {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 3px;
    border-radius: var(--radius-button);
    background: var(--color-hover);
  }

  .seg-pill {
    min-height: 26px;
    padding: 0 11px;
    border-radius: var(--radius-button);
    font-size: var(--text-caption);
    font-weight: 500;
    color: var(--color-muted);
  }

  .seg-pill:hover {
    color: var(--color-ink);
  }

  .seg-pill.chosen {
    background: var(--color-chosen);
    color: var(--color-ink);
    box-shadow: var(--shadow-chosen);
  }

  .search-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--control);
    padding: 0 10px;
    border-radius: var(--radius-control);
    border: 1px solid var(--color-outline);
    background: var(--color-field);
    color: var(--color-subtle);
    min-width: 210px;
  }

  .search-input {
    border: none !important;
    outline: none !important;
    padding: 0 !important;
    height: auto !important;
    background: transparent !important;
  }

  .table-wrap {
    flex: 1;
    min-height: 0;
    overflow: auto;
    border: 1px solid var(--color-rule-subtle);
    border-radius: var(--radius-card);
    scrollbar-color: var(--color-rule) transparent;
  }

  .findings-table {
    width: 100%;
    table-layout: fixed;
    border-collapse: collapse;
  }

  .findings-table th {
    position: sticky;
    top: 0;
    z-index: 1;
    text-align: left;
    font-size: var(--text-caption);
    color: var(--color-subtle);
    background: var(--color-inset);
    padding: 8px 12px;
    border-bottom: 1px solid var(--color-rule-subtle);
  }

  .findings-table td {
    padding: 8px 12px;
    border-bottom: 1px solid var(--color-rule-subtle);
    vertical-align: middle;
  }

  .findings-table tbody tr {
    cursor: pointer;
  }

  .findings-table tbody tr {
    /* The heading stays over the first rows. */
    scroll-margin-top: 36px;
  }

  .findings-table tbody tr:focus-visible {
    outline-offset: -3px;
  }

  .findings-table tbody tr:hover {
    background: var(--color-hover);
  }

  .findings-table tbody tr.selected {
    background: var(--color-saved);
  }

  .code-cell {
    overflow: hidden;
    font-weight: 500;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status-col {
    width: 148px;
  }

  .check-col {
    width: 150px;
  }

  .path-line {
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .file-kind {
    color: var(--color-subtle);
    display: inline-flex;
  }

  .path-text {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .dir {
    flex: 1 1000 0;
    min-width: 0;
    color: var(--color-subtle);
    font-size: var(--text-caption);
  }

  .name {
    flex: 0 1 auto;
    min-width: 0;
  }

  .findings-table .size-cell {
    width: 84px;
    text-align: right;
    color: var(--color-subtle);
    white-space: nowrap;
  }

  .findings-table .msg-cell {
    width: 32%;
    overflow: hidden;
    color: var(--color-muted);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* The inspector has what a narrow table leaves out. */
  @container stock (max-width: 760px) {
    .findings-table .msg-cell {
      display: none;
    }
  }

  @container stock (max-width: 700px) {
    .headline-text h1 {
      font-size: var(--text-title);
      line-height: 32px;
    }

    .csv-label,
    .next-tier {
      display: none;
    }

    .seg-pill {
      padding: 0 8px;
    }
  }

  /* The files keep a height to work in, and the pane scrolls to them. */
  @container stock (max-width: 440px) {
    .section-hint,
    .findings-table :is(.status-col, .status-cell) {
      display: none;
    }

    .folder-grid {
      max-height: 92px;
    }
  }

  @container stock (max-width: 540px) {
    .headline {
      flex-wrap: wrap;
    }

    .headline-text {
      flex-basis: calc(100% - 100px);
    }

    .headline-action {
      flex: 1 0 100%;
      align-items: stretch;
    }

    .headline-action .button.primary,
    .headline-action .button.stop {
      flex: 1;
    }

    .headline-note {
      justify-content: center;
    }

    .findings-table .size-cell {
      display: none;
    }

    .status-col,
    .check-col {
      width: 126px;
    }

    .filter-pills {
      flex-wrap: wrap;
    }
  }

  .blocker {
    flex: none;
    padding: var(--space-3) var(--space-4) var(--space-4);
    border: 1px solid transparent;
    border-radius: var(--radius-card);
    background: var(--color-warn-surface);
    color: var(--color-warn-ink);
    overflow-wrap: anywhere;
    user-select: text;
  }

  .blocker h2 {
    margin: 0;
    font-size: var(--text-card);
    font-weight: 500;
  }

  .blocker p {
    margin: 2px 0 0;
    max-width: 68ch;
  }

  .blocker-path {
    font-weight: 500;
  }

  .blocker-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2) var(--space-4);
    margin-top: var(--space-3);
  }

  .link-button {
    padding: 2px 0;
    border: 0;
    background: none;
    color: var(--color-action);
    font-weight: 500;
  }

  .link-button:hover {
    text-decoration: underline;
    text-underline-offset: 3px;
  }

  .blocker .link-button {
    color: inherit;
  }

  .empty-action {
    margin-top: var(--space-3);
  }

  .depths {
    display: grid;
    grid-template-columns: auto minmax(0, 44ch);
    gap: var(--space-2) var(--space-4);
    margin: var(--space-2) 0 0;
    text-align: left;
  }

  .depths dt {
    font-weight: 500;
  }

  .depths dd {
    margin: 0;
    color: var(--color-subtle);
  }

  .table-footer {
    display: flex;
    justify-content: space-between;
    gap: var(--space-4);
    padding: 8px 12px;
    font-size: var(--text-caption);
    color: var(--color-subtle);
    background: var(--color-inset);
  }

  .empty-state {
    height: 100%;
    min-height: 140px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
    padding: var(--space-6);
    gap: 6px;
  }

  .empty-title {
    margin: 0;
    font-size: var(--text-card);
    font-weight: 500;
  }

  .empty-sub {
    margin: 0;
    max-width: 480px;
    color: var(--color-subtle);
  }
</style>
