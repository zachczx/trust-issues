<script>
  import Icon from './Icon.svelte';
  import { codeLabel, formatBytes, formatNumber, statusLabel, tierLabel } from './format.js';
  import { verdict } from './summary.js';

  let {
    inventory,
    inventoryLoading,
    activeRun,
    snapshot,
    folderProgress,
    findings,
    findingsTotal,
    findingsLoading,
    selectedTier,
    selectedFolders,
    folderScope,
    noFolders,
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
    return 'Choose a backup folder in Audit options.';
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
    </div>

    <div class="headline-action">
      <div class="action-buttons">
        {#if running}
          <button class="button stop large" type="button" onclick={onStopAudit}>
            <Icon name="stop" size={20} />
            Stop audit
          </button>
        {:else if canResume}
          <button class="button primary" type="button" onclick={() => onResumeAudit(activeRun.id)}>
            <Icon name="play" size={20} />
            Resume audit
          </button>
          <button class="button secondary" type="button" onclick={onStartAudit}>New run</button>
        {:else}
          <button
            class="button primary"
            type="button"
            disabled={inventoryLoading || !inventory || noFolders}
            onclick={onStartAudit}
          >
            <Icon name="play" size={20} />
            Start {selectedTier === 'tier1' ? 'Tier 1' : selectedTier === 'tier2' ? 'Tier 2' : 'Tier 3'}
          </button>
        {/if}

        {#if activeRun && !running}
          <button
            class="button secondary compact"
            type="button"
            onclick={() => onExportCsv(activeRun.id, statusFilter !== 'all')}
            title="Save CSV report off your backup drive"
          >
            <Icon name="download" size={16} />
            CSV
          </button>
        {/if}
      </div>
      {#if !running && inventory}
        <span class="headline-note">
          <span>{tierLabel(selectedTier)}</span>
          <kbd>Ctrl+Enter</kbd>
        </span>
      {/if}
    </div>
  </div>

  {#if folderCards.length > 0}
    <section class="folders-section" aria-label="Archive folders">
      <div class="section-bar">
        <h2>Archive folders</h2>
        {#if folderFilter !== 'all'}
          <button class="button secondary compact clear-btn" type="button" onclick={() => onChangeFolderFilter('all')}>
            Showing {folderFilter} ×
          </button>
        {:else}
          <span class="section-hint">Click a folder to filter findings</span>
        {/if}
      </div>

      <div class="folder-grid">
        {#each folderCards as card (card.name)}
          <button
            type="button"
            class={[
              'folder-card',
              folderFilter === card.name && 'active',
              card.checked > 0 && card.error + card.warn + card.unverified === 0 && 'healthy',
              card.error === 0 && card.warn + card.unverified > 0 && 'has-warn',
              card.error > 0 && 'has-error',
              !card.included && 'muted',
            ]}
            onclick={() => onChangeFolderFilter(folderFilter === card.name ? 'all' : card.name)}
            oncontextmenu={(event) => onFolderMenu(event, card.name)}
          >
            <div class="fc-top">
              <span class="fc-name">{card.name}</span>
              {#if card.error > 0}
                <span class="fc-badge err tabular">{card.error} err</span>
              {:else if card.unverified > 0}
                <span class="fc-badge warn tabular" title="Not fully checked">{card.unverified} unsure</span>
              {:else if card.warn > 0}
                <span class="fc-badge warn tabular">{card.warn} warn</span>
              {:else if card.checked > 0 && card.checked >= card.total}
                <span class="fc-badge ok"><Icon name="check" size={13} /></span>
              {/if}
            </div>
            <div class="fc-stats tabular">
              <span>{formatNumber(card.total)}</span>
              <span>{formatBytes(card.bytes)}</span>
            </div>
            <div class="fc-bar">
              <div class="fc-bar-fill" style={`width: ${card.pct}%`}></div>
            </div>
          </button>
        {/each}
      </div>
    </section>
  {/if}

  <section class="findings-section" aria-label="Audit findings">
    <div class="filter-bar">
      <div class="filter-pills" role="tablist" aria-label="Filter findings by status">
        {#each [
          ['issues', `Issues (${formatNumber(issueCount)})`],
          ['error', `Errors (${formatNumber(errorCount)})`],
          ['unverified', `Not fully checked (${formatNumber(unverifiedCount)})`],
          ['warn', `Warnings (${formatNumber(warnCount)})`],
          ['ok', `Healthy (${formatNumber(okCount)})`],
          ['all', 'All'],
        ] as [key, label]}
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

    <div class="table-wrap">
      {#if !activeRun && !running}
        <div class="empty-state">
          <p class="empty-title">No audit run yet</p>
          <p class="empty-sub">
            Start with <strong>Tier 1 · Structure</strong> to sweep file headers, trailers,
            ISO BMFF <code>moov</code> atoms, and null-filled files quickly — then step up
            to <strong>Tier 2</strong> for full photo pixel decodes and video probes.
          </p>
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
              <th style="width: 142px;">Status</th>
              <th style="width: 132px;">Check</th>
              <th>File</th>
              <th style="width: 84px; text-align: right;">Size</th>
              <th>Detail</th>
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
                <td>
                  <span class={`pill pill-${item.status}`}>
                    {statusLabel(item.status)}
                  </span>
                </td>
                <td class="code-cell">{codeLabel(item.code)}</td>
                <td class="path-cell" title={item.rel_path}>
                  <div class="path-line">
                    <span class="file-kind">
                      <Icon name={item.media_kind === 'video' ? 'video' : 'image'} size={15} />
                    </span>
                    <span class="path-text">{item.rel_path}</span>
                  </div>
                </td>
                <td class="size-cell tabular">{formatBytes(item.size_bytes)}</td>
                <td class="msg-cell" title={item.message}>{item.message}</td>
              </tr>
            {/each}
          </tbody>
        </table>
        {#if findingsTotal > findings.length}
          <div class="table-footer tabular">
            Showing {formatNumber(findings.length)} of {formatNumber(findingsTotal)} matching files. Narrow by folder or search, or export CSV.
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
    overflow: hidden;
  }

  .headline {
    display: flex;
    align-items: center;
    gap: var(--space-4);
    flex-wrap: wrap;
    flex: none;
  }

  .headline-badge {
    width: 60px;
    height: 60px;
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
    min-width: 200px;
  }

  .headline-text h1 {
    margin: 0;
    font-size: var(--text-hero);
    line-height: 40px;
    font-variation-settings: var(--font-round);
    letter-spacing: -0.01em;
  }

  .headline-text p {
    margin: 2px 0 0;
    color: var(--color-subtle);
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

  .folder-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(136px, 1fr));
    gap: var(--space-2);
  }

  .folder-card {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 9px 11px;
    border-radius: var(--radius-card);
    border: 1px solid var(--color-rule-subtle);
    background: var(--color-inset);
    text-align: left;
    transition: background-color 140ms var(--ease-move), border-color 140ms var(--ease-move);
  }

  .folder-card:hover {
    background: var(--color-inset-hover);
  }

  .folder-card.healthy {
    background: var(--color-saved);
    border-color: transparent;
  }

  .folder-card.has-warn {
    background: var(--color-slot);
    border-color: var(--color-slot-edge);
  }

  .folder-card.has-error {
    background: var(--color-error-surface);
    border-color: color-mix(in srgb, var(--color-error) 50%, transparent);
  }

  .folder-card.active {
    box-shadow: 0 0 0 2px var(--color-action);
  }

  .folder-card.muted {
    opacity: 0.5;
  }

  .fc-top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }

  .fc-name {
    font-weight: 500;
    color: var(--color-ink);
  }

  .fc-badge {
    flex: none;
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    padding: 1px 6px;
    border-radius: var(--radius-full);
    font-size: 11px;
    font-weight: 500;
  }

  .fc-badge.ok {
    background: color-mix(in srgb, var(--color-action) 16%, transparent);
    color: var(--color-success);
  }

  .fc-badge.warn {
    background: var(--color-alert-fill);
    color: var(--color-alert-fill-ink);
  }

  .fc-badge.err {
    background: var(--color-error);
    color: var(--color-on-error);
  }

  .fc-stats {
    display: flex;
    justify-content: space-between;
    font-size: var(--text-caption);
    color: var(--color-subtle);
  }

  .fc-bar {
    height: 4px;
    border-radius: var(--radius-full);
    background: color-mix(in srgb, var(--color-ink) 10%, transparent);
    overflow: hidden;
  }

  .fc-bar-fill {
    height: 100%;
    background: var(--color-action);
    transition: width 180ms var(--ease-move);
  }

  .findings-section {
    flex: 1;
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
    font-weight: 500;
    white-space: nowrap;
  }

  .path-cell {
    max-width: 320px;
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

  .size-cell {
    text-align: right;
    color: var(--color-subtle);
    white-space: nowrap;
  }

  .msg-cell {
    color: var(--color-muted);
    max-width: 280px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .table-footer {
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
