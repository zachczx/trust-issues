<script>
  import { onMount } from 'svelte';
  import Icon from './Icon.svelte';
  import { previewUrl } from './bridge.js';
  import {
    codeLabel,
    formatBytes,
    formatDateTime,
    formatNumber,
    statusLabel,
    tierLabel,
  } from './format.js';
  import { verdict } from './summary.js';

  // What a run found, in a dialog. groups are the kinds of problem, each
  // { key, status, code, count }; uncounted is how many problems are in none of
  // them. pictures are damaged or doubtful files that the window can draw.
  let {
    run,
    groups = [],
    uncounted = 0,
    pictures = [],
    folders = [],
    onView = () => {},
    onShowCode = () => {},
    onShowFolder = () => {},
    onShowIssues = () => {},
    onExport = () => {},
    onClose = () => {},
  } = $props();

  let dialogEl;
  let titleEl;
  onMount(() => {
    dialogEl.showModal();
    // The title takes the focus, so that a stray key does not close it.
    titleEl.focus();
  });

  let result = $derived(verdict(run));
  let issues = $derived(run.error_count + run.unverified_count + run.warn_count);
  let busiest = $derived(Math.max(1, ...groups.map((group) => group.count)));
  let missingTools = $derived(groups.some((group) => group.code === 'tool_missing'));
  let unread = $derived(groups.some((group) => group.code === 'unreadable'));
  let troubled = $derived(
    folders
      .map((folder) => ({
        name: folder.folder,
        checked: folder.checked,
        issues: folder.error_count + folder.unverified_count + folder.warn_count,
      }))
      .filter((folder) => folder.issues)
      .sort((a, b) => b.issues - a.issues)
  );

  // A file that has gone since, or is too damaged to draw, is left out.
  let gone = $state({});
  let drawable = $derived(pictures.filter((item) => !gone[item.rel_path]));
  const tiles = 8;
  let shown = $derived(drawable.slice(0, drawable.length > tiles ? tiles - 1 : tiles));
</script>

<dialog
  bind:this={dialogEl}
  aria-labelledby="summary-title"
  aria-describedby="summary-when"
  onclose={onClose}
  onclick={(event) => event.target === dialogEl && dialogEl.close()}
>
  <div class="modal">
    <div class="head">
      <span class="badge" data-tone={result.tone} aria-hidden="true">
        <Icon name={result.tone === 'settled' ? 'check' : 'priority'} size={28} />
      </span>
      <div class="heading">
        <h2 id="summary-title" tabindex="-1" bind:this={titleEl}>{result.text}</h2>
        <p id="summary-when">
          {tierLabel(run.tier)}. {formatDateTime(run.started_at)} to {formatDateTime(run.ended_at)}
        </p>
      </div>
      <button
        class="icon-button"
        type="button"
        onclick={() => dialogEl.close()}
        aria-label="Close summary"
        title="Close (Esc)"
      >
        <Icon name="close" size={18} />
      </button>
    </div>

    <div class="body">
      {#if shown.length}
        <div class="pictures">
          {#each shown as item, index (item.rel_path)}
            <button
              type="button"
              title={item.rel_path}
              onclick={() => onView(drawable, index)}
              aria-label={`View ${item.rel_path}`}
            >
              <img
                src={previewUrl(item)}
                alt=""
                decoding="async"
                draggable="false"
                onerror={() => (gone[item.rel_path] = true)}
              />
            </button>
          {/each}
          {#if drawable.length > shown.length}
            <button type="button" onclick={() => onView(drawable, shown.length)}>
              {formatNumber(drawable.length - shown.length)} more
            </button>
          {/if}
        </div>
      {/if}

      <dl class="figures tabular">
        <div>
          <dt>Checked</dt>
          <dd>{formatNumber(run.checked_files)}</dd>
        </div>
        <div>
          <dt>{run.tier === 'tier1' ? 'Sound structure' : 'Healthy'}</dt>
          <dd>{formatNumber(run.ok_count)}</dd>
        </div>
        <div>
          <dt>Size</dt>
          <dd>{formatBytes(run.bytes_scanned)}</dd>
        </div>
      </dl>

      {#if groups.length}
        <section class="rows" aria-label="What was found">
          {#each groups as group (group.key)}
            <button type="button" onclick={() => onShowCode(group)} title="Show these files">
              <span class="name">{codeLabel(group.code)}</span>
              <span class="bar" aria-hidden="true">
                <span
                  data-status={group.status}
                  style:width={`${(group.count / busiest) * 100}%`}
                ></span>
              </span>
              <span class="kind">{statusLabel(group.status)}</span>
              <strong>{formatNumber(group.count)}</strong>
            </button>
          {/each}
          {#if uncounted > 0}
            <button type="button" onclick={onShowIssues} title="Show every problem">
              <span class="name">Others</span>
              <span></span>
              <span></span>
              <strong>{formatNumber(uncounted)}</strong>
            </button>
          {/if}
        </section>
      {/if}

      {#if troubled.length && folders.length > 1}
        <section class="rows folders" aria-label="Folders with something to look at">
          {#each troubled as folder (folder.name)}
            <button type="button" onclick={() => onShowFolder(folder.name)} title="Show this folder">
              <span class="name">{folder.name}</span>
              <strong>{formatNumber(folder.issues)} of {formatNumber(folder.checked)}</strong>
            </button>
          {/each}
        </section>
      {/if}

      {#if missingTools || unread}
        <div class="notes">
          {#if missingTools}
            <p>
              A tool needed for this check is not installed, so some files only had their structure
              checked. Options lists the tools. Install it, reopen the app and audit again.
            </p>
          {/if}
          {#if unread}
            <p>Some files or folders could not be opened, so nothing is known about them.</p>
          {/if}
        </div>
      {/if}
      {#if run.tier === 'tier1' && run.checked_files > 0}
        <p class="plain">
          This tier does not look for damage inside pictures and videos. Photos + Probes does.
        </p>
      {/if}
    </div>

    <div class="actions">
      <button class="button secondary" type="button" onclick={onExport}>
        <Icon name="download" size={18} />
        Save CSV
      </button>
      {#if issues}
        <button class="button secondary" type="button" onclick={() => dialogEl.close()}>Done</button>
        <button class="button primary" type="button" onclick={onShowIssues}>
          Show what needs a look
        </button>
      {:else}
        <button class="button primary" type="button" onclick={() => dialogEl.close()}>Done</button>
      {/if}
    </div>
  </div>
</dialog>

<style>
  dialog {
    width: min(620px, calc(100vw - 48px));
    max-width: none;
    max-height: min(92vh, 780px);
    margin: auto;
    padding: 0;
    border: 0;
    border-radius: var(--radius-pane);
    background: transparent;
    color: var(--color-ink);
    overflow: visible;
    animation: enter-up 150ms cubic-bezier(0, 0, 0, 1);
  }

  dialog::backdrop {
    background: var(--color-scrim);
  }

  .modal {
    display: flex;
    flex-direction: column;
    max-height: min(92vh, 780px);
    border: 1px solid var(--color-rule);
    border-radius: var(--radius-pane);
    background: var(--color-canvas);
    box-shadow: var(--shadow-overlay);
    overflow: hidden;
  }

  .head {
    display: flex;
    align-items: center;
    gap: var(--space-4);
    padding: var(--space-5) var(--space-6) var(--space-4);
  }

  .head .icon-button {
    align-self: flex-start;
  }

  .badge {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
    width: 52px;
    height: 52px;
    border-radius: var(--radius-card);
    background: var(--color-inset);
    color: var(--color-muted);
  }

  .badge[data-tone='settled'] {
    background: var(--color-saved);
    color: var(--color-success);
  }

  .badge[data-tone='warn'] {
    background: var(--color-tally);
    color: var(--color-tally-ink);
  }

  .badge[data-tone='error'] {
    background: var(--color-error-surface);
    color: var(--color-error-ink);
  }

  .heading {
    flex: 1;
    min-width: 0;
  }

  h2 {
    margin: 0;
    font-size: var(--text-title);
    font-variation-settings: var(--font-round);
    line-height: 32px;
  }

  h2:focus {
    outline: none;
  }

  .heading p {
    margin: 2px 0 0;
    color: var(--color-muted);
  }

  .body {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    padding: 0 var(--space-6) var(--space-5);
    overflow-y: auto;
    scrollbar-color: var(--color-rule) transparent;
  }

  .body > * {
    flex: none;
    margin: 0;
  }

  .pictures {
    display: grid;
    grid-template-columns: repeat(8, minmax(0, 1fr));
    gap: var(--space-2);
  }

  .pictures button {
    aspect-ratio: 1;
    border-radius: var(--radius-cell);
    background: var(--color-inset);
    color: var(--color-muted);
    font-size: var(--text-caption);
    overflow: hidden;
  }

  .pictures button:has(img) {
    cursor: zoom-in;
  }

  .pictures img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .figures {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3) var(--space-8);
  }

  dt {
    color: var(--color-subtle);
    font-size: var(--text-caption);
    line-height: 16px;
  }

  dd {
    margin: 0;
    font-size: var(--text-card);
    font-weight: 500;
    line-height: 24px;
  }

  .rows {
    padding: var(--space-1) var(--space-2);
    border-radius: var(--radius-card);
    background: var(--color-sheet);
  }

  .rows button {
    display: grid;
    grid-template-columns: 150px minmax(0, 1fr) auto minmax(56px, auto);
    align-items: center;
    gap: var(--space-3);
    width: 100%;
    min-height: 40px;
    padding: 0 var(--space-2);
    border-radius: var(--radius-cell);
    text-align: left;
  }

  .rows.folders button {
    grid-template-columns: minmax(0, 1fr) auto;
  }

  .rows button + button {
    border-top: 1px solid var(--color-rule-subtle);
  }

  .rows button:hover {
    background: var(--color-hover);
  }

  .name {
    overflow: hidden;
    font-weight: 500;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .kind {
    color: var(--color-subtle);
  }

  .rows strong {
    font-variant-numeric: tabular-nums;
    text-align: right;
  }

  .bar span {
    display: block;
    height: 8px;
    border-radius: var(--radius-full);
    background: var(--color-tally);
  }

  .bar span[data-status='error'] {
    background: var(--color-error);
  }

  .notes {
    padding: var(--space-3) var(--space-4);
    border-radius: var(--radius-control);
    background: var(--color-warn-surface);
    color: var(--color-warn-ink);
  }

  .notes p {
    margin: 0;
  }

  .notes p + p {
    margin-top: var(--space-2);
  }

  .plain {
    color: var(--color-muted);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: var(--space-2);
    padding: var(--space-3) var(--space-6) var(--space-5);
  }

  .actions .button.primary {
    min-height: var(--control);
    font-size: var(--text-body);
    line-height: 20px;
  }
</style>
