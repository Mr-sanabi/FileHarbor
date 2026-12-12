<script lang="ts">
  import { onMount, tick } from 'svelte';
  import CategoryTreemap from './lib/CategoryTreemap.svelte';
  import Icon from './lib/Icon.svelte';
  import { api } from './lib/api';
  import { categories, displayName, parentPath, formatBytes } from './lib/types';
  import type { Category, CatalogOptions, Snapshot, SortField, View } from './lib/types';

  let snapshot = $state<Snapshot | null>(null);
  let treemapTotals = $state.raw<number[]>([]);
  let view = $state<View>('catalog');
  let category = $state<Category | null>(null);
  let sort = $state('size-desc');
  let page = $state(0);
  let selected = $state<number[]>([]);
  let loading = $state(true);
  let mutating = $state(false);
  let stopping = $state(false);
  let error = $state('');
  let windowMaximized = $state(false);
  let desiredSize: { width: number; height: number } | null = null;
  let resizing = false;
  let resizeOrigin: { x: number; y: number; width: number; height: number } | null = null;
  let reviewItems = $state<Snapshot['files']>([]);
  let reviewLoading = $state(false);
  let reviewError = $state(false);
  let requestVersion = 0;
  let fetching = false;
  let tableScroll: HTMLDivElement;
  let polling = false;
  const dateFormat = new Intl.DateTimeFormat('en-GB', {
    day: '2-digit',
    month: 'short',
    year: 'numeric',
  });

  const files = $derived(snapshot?.files ?? []);
  const selectableFiles = $derived(files.filter((file) => file.entry_kind !== 'folder'));
  const scanning = $derived(snapshot?.scan.phase === 'scanning');
  const total = $derived(snapshot?.overall ?? { file_count: 0, total_bytes: 0 });
  const quarantine = $derived(snapshot?.quarantine ?? { file_count: 0, total_bytes: 0 });
  const filtered = $derived(snapshot?.filtered ?? { file_count: 0, total_bytes: 0 });
  const activeCategory = $derived(categories.find((item) => item.id === category));
  const title = $derived(
    view === 'quarantine' ? 'Quarantine' : (activeCategory?.label ?? 'All items'),
  );
  const allChecked = $derived(
    selectableFiles.length > 0 && selectableFiles.every((file) => selected.includes(file.id)),
  );
  const selectedSize = $derived(
    files
      .filter((file) => selected.includes(file.id))
      .reduce((sum, file) => sum + file.size_bytes, 0),
  );
  const statusLabel = $derived(
    scanning
      ? stopping
        ? 'Stopping scan'
        : snapshot?.scan.current_item
          ? `Measuring ${snapshot.scan.current_item}`
          : 'Scanning your files'
      : snapshot?.scan.phase === 'completed'
        ? 'Scan complete'
        : snapshot?.scan.phase === 'stopped'
          ? 'Scan stopped'
          : snapshot?.scan.phase === 'failed'
            ? 'Scan interrupted'
            : 'Ready to scan',
  );

  const reviewKey = $derived(`${quarantine.file_count}:${quarantine.total_bytes}`);

  $effect(() => {
    const key = reviewKey;
    if (view === 'quarantine') return;
    if (key === '0:0') {
      reviewItems = [];
      reviewLoading = false;
      reviewError = false;
      return;
    }

    let current = true;
    reviewLoading = true;
    reviewError = false;
    void api
      .snapshot({
        view: 'quarantine',
        category: null,
        sort_by: 'size_bytes',
        descending: true,
        page: 0,
      })
      .then((result) => {
        if (current) reviewItems = result.files;
      })
      .catch(() => {
        if (current) {
          reviewItems = [];
          reviewError = true;
        }
      })
      .finally(() => {
        if (current) reviewLoading = false;
      });
    return () => {
      current = false;
    };
  });

  function windowAction(action: Parameters<typeof api.windowAction>[0]) {
    void api.windowAction(action).catch((failure) => {
      error = failure instanceof Error ? failure.message : String(failure);
    });
  }

  async function applyWindowSize(width: number, height: number) {
    desiredSize = { width, height };
    if (resizing) return;
    resizing = true;
    try {
      while (desiredSize) {
        const size = desiredSize;
        desiredSize = null;
        await api.resizeWindow(size.width, size.height);
      }
    } catch (failure) {
      desiredSize = null;
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      resizing = false;
    }
  }

  function startResize(event: PointerEvent) {
    if (event.button !== 0) return;
    const target = event.currentTarget as HTMLButtonElement;
    target.setPointerCapture(event.pointerId);
    resizeOrigin = {
      x: event.screenX,
      y: event.screenY,
      width: window.innerWidth,
      height: window.innerHeight,
    };
  }

  function moveResize(event: PointerEvent) {
    if (!resizeOrigin) return;
    const { x, y, width, height } = resizeOrigin;
    void applyWindowSize(width + event.screenX - x, height + event.screenY - y);
  }

  function keyboardResize(event: KeyboardEvent) {
    const offsets: Record<string, [number, number]> = {
      ArrowLeft: [-32, 0],
      ArrowRight: [32, 0],
      ArrowUp: [0, -32],
      ArrowDown: [0, 32],
    };
    const delta = offsets[event.key];
    if (!delta) return;
    event.preventDefault();
    void applyWindowSize(window.innerWidth + delta[0], window.innerHeight + delta[1]);
  }

  function options(): CatalogOptions {
    const mapping: Record<string, [SortField, boolean]> = {
      'size-desc': ['size_bytes', true],
      'size-asc': ['size_bytes', false],
      'date-desc': ['modified_at', true],
      'date-asc': ['modified_at', false],
      'name-asc': ['path', false],
    };
    const [sort_by, descending] = mapping[sort];
    return { view, category: view === 'quarantine' ? null : category, sort_by, descending, page };
  }

  function updateTreemap(summaries: Snapshot['categories']) {
    const sizes = new Map(summaries.map((item) => [item.category, item.total_bytes]));
    const totals = categories.map((item) => sizes.get(item.id) ?? 0);
    if (totals.some((bytes, index) => bytes !== treemapTotals[index])) treemapTotals = totals;
  }

  async function refresh(showLoading = false, resetScroll = false) {
    const version = ++requestVersion;
    fetching = true;
    if (showLoading) loading = true;
    try {
      const next = await api.snapshot(options());
      if (version !== requestVersion) return;
      const clampedPage = next.page !== page;
      const selectedPaths = new Map(
        files.filter((file) => selected.includes(file.id)).map((file) => [file.id, file.path]),
      );
      snapshot = next;
      updateTreemap(next.categories);
      page = next.page;
      selected = selected.filter((id) =>
        next.files.some(
          (file) =>
            file.entry_kind !== 'folder' && file.id === id && file.path === selectedPaths.get(id),
        ),
      );
      if (next.scan.phase !== 'scanning') stopping = false;
      error = '';
      if (resetScroll || clampedPage) {
        await tick();
        if (version === requestVersion) tableScroll?.scrollTo({ top: 0, left: 0 });
      }
    } catch (failure) {
      if (version === requestVersion)
        error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      if (version === requestVersion) {
        fetching = false;
        loading = false;
      }
    }
  }

  function navigate(nextView: View, nextCategory: Category | null = null) {
    view = nextView;
    category = nextCategory;
    page = 0;
    selected = [];
    void refresh(true, true);
  }

  function toggle(id: number) {
    selected = selected.includes(id) ? selected.filter((value) => value !== id) : [...selected, id];
  }

  async function scan() {
    mutating = true;
    error = '';
    selected = [];
    page = 0;
    try {
      if (scanning) {
        stopping = true;
        await api.stopScan();
      } else {
        const { started } = await api.startScan();
        if (started && snapshot) {
          const empty = { file_count: 0, total_bytes: 0 };
          snapshot = {
            ...snapshot,
            files: view === 'quarantine' ? files : [],
            overall: empty,
            filtered: view === 'quarantine' ? quarantine : empty,
            categories: [],
            scan: { phase: 'scanning', discovered: 0, skipped: 0, error: null },
            recovered: false,
            cleared_component_marks: 0,
          };
          updateTreemap([]);
        }
      }
      await refresh(false, true);
    } catch (failure) {
      stopping = false;
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      mutating = false;
    }
  }

  async function markSelection() {
    mutating = true;
    error = '';
    try {
      const paths = Object.fromEntries(
        files
          .filter((file) => selected.includes(file.id))
          .map((file) => [String(file.id), file.path]),
      );
      await api.quarantine([...selected], view !== 'quarantine', paths);
      selected = [];
      await refresh();
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      mutating = false;
    }
  }

  function changePage(delta: number) {
    page += delta;
    selected = [];
    void refresh(true, true);
  }
  function changeSort() {
    page = 0;
    selected = [];
    void refresh(true, true);
  }
  function categoryCount(id: Category) {
    return snapshot?.categories.find((item) => item.category === id)?.file_count ?? 0;
  }
  function categorySize(id: Category) {
    return snapshot?.categories.find((item) => item.category === id)?.total_bytes ?? 0;
  }
  function date(timestamp: number) {
    return dateFormat.format(new Date(timestamp * 1000));
  }

  async function pollProgress() {
    if (fetching || mutating || polling) return;
    polling = true;
    try {
      const update = await api.status();
      if (!snapshot || update.revision > snapshot.revision) await refresh();
      else if (update.revision === snapshot.revision) {
        snapshot = { ...snapshot, scan: update.scan };
        if (update.scan.phase !== 'scanning') stopping = false;
      }
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      polling = false;
    }
  }

  onMount(() => {
    let disposeWindowState: (() => void) | undefined;
    let mounted = true;
    void api
      .observeWindowMaximized((maximized) => {
        windowMaximized = maximized;
      })
      .then((dispose) => {
        if (mounted) disposeWindowState = dispose;
        else dispose?.();
      })
      .catch(() => {
        /* Catalog loading handles bridge errors. */
      });
    void refresh();
    const timer = setInterval(() => {
      if (scanning) void pollProgress();
    }, 650);
    return () => {
      mounted = false;
      disposeWindowState?.();
      clearInterval(timer);
      requestVersion++;
    };
  });
</script>

<svelte:head><title>{title} — FileHarbor</title></svelte:head>

<div class="workspace">
  <header class="topbar">
    <div class="brand pywebview-drag-region flex items-center gap-3">
      <div class="brand-mark">
        <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <path
            d="M5 19V5h14M5 12h10M10 19v-7"
            stroke="currentColor"
            stroke-width="2.3"
            stroke-linecap="square"
          />
        </svg>
      </div>
      <span>FileHarbor<span class="brand-dot">.</span></span>
    </div>
    <button
      type="button"
      class="primary-button scan-command flex items-center gap-2"
      onclick={scan}
      disabled={loading || mutating || stopping}
      data-testid="scan-button"
    >
      <Icon name={scanning ? 'stop' : 'scan'} size={17} />
      {scanning
        ? stopping
          ? 'Stopping…'
          : 'Stop scan'
        : total.file_count
          ? 'Scan again'
          : 'Scan computer'}
    </button>
    <div class="window-drag pywebview-drag-region" aria-hidden="true"></div>
    <div class="window-controls" aria-label="Window controls" role="group">
      <button
        type="button"
        aria-label="Minimize"
        title="Minimize"
        onclick={() => windowAction('minimize')}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 8h10" /></svg>
      </button>
      <button
        type="button"
        aria-label={windowMaximized ? 'Restore' : 'Maximize'}
        title={windowMaximized ? 'Restore' : 'Maximize'}
        onclick={() => windowAction('toggle-maximize')}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true">
          {#if windowMaximized}
            <path d="M5 3h8v8m-3 2H3V6h7z" />
          {:else}
            <path d="M3 3h10v10H3z" />
          {/if}
        </svg>
      </button>
      <button
        type="button"
        class="window-close"
        aria-label="Close"
        title="Close"
        onclick={() => windowAction('close')}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 3l10 10M13 3L3 13" /></svg>
      </button>
    </div>
  </header>

  <aside class="sidebar">
    <nav aria-label="Catalog and file categories" class="navigation">
      <button
        type="button"
        class:active={view === 'catalog' && !category}
        aria-current={view === 'catalog' && !category ? 'page' : undefined}
        onclick={() => navigate('catalog')}
      >
        <Icon name="grid" size={16} /><span>All items</span>
      </button>
      <button
        type="button"
        class:active={view === 'quarantine'}
        aria-current={view === 'quarantine' ? 'page' : undefined}
        onclick={() => navigate('quarantine')}
      >
        <Icon name="shield" size={16} /><span>Quarantine</span>
        {#if quarantine.file_count}
          <span class="nav-count" title={formatBytes(quarantine.total_bytes)}>
            {quarantine.file_count.toLocaleString('en-US')}
          </span>
        {/if}
      </button>
      <h2>Categories</h2>
      {#each categories as item (item.id)}
        <button
          type="button"
          class:active={view === 'catalog' && category === item.id}
          aria-current={view === 'catalog' && category === item.id ? 'page' : undefined}
          onclick={() => navigate('catalog', item.id)}
          aria-label={`${item.label}, ${formatBytes(categorySize(item.id))}, ${categoryCount(item.id).toLocaleString('en-US')} items`}
        >
          <span class="category-icon" style:color={item.color}>
            <Icon name={item.icon} size={15} />
          </span>
          <span>{item.label}</span>
          <span class="category-size">{formatBytes(categorySize(item.id))}</span>
        </button>
      {/each}
    </nav>
  </aside>

  <main>
    <div class="main-content">
      {#if error || snapshot?.scan.error}
        <div class="notice error-notice flex items-center gap-3" role="alert">
          <Icon name="info" /><span>{error || snapshot?.scan.error}</span>
          <button class="text-button" onclick={() => refresh(true)}>Retry</button>
        </div>
      {/if}
      {#if snapshot?.recovered}
        <div class="notice flex items-center gap-3">
          <Icon name="refresh" size={16} /><span>
            Your saved catalog was recovered after an interrupted session. Scan again to refresh it.
          </span>
        </div>
      {/if}
      {#if snapshot?.cleared_component_marks}
        <div class="notice flex items-center gap-3" role="status">
          <Icon name="shield" size={16} />
          <span>
            {snapshot.cleared_component_marks} old marks on internal game files were cleared. Review the
            whole installation in Games before setting it aside.
          </span>
        </div>
      {/if}

      <div class="catalog-workspace">
        <div class="catalog-view">
          <div class="results-heading">
            <div class="results-context">
              <h1>{title}</h1>
              {#if category || view === 'quarantine'}
                <span class="results-total" aria-label="Total size">
                  {formatBytes(filtered.total_bytes)}
                </span>
              {/if}
            </div>
            <div class="sort-control flex items-center gap-2">
              <span>Sort by</span><select
                aria-label="Sort items"
                value={sort}
                onchange={(event) => {
                  sort = event.currentTarget.value;
                  changeSort();
                }}
                disabled={loading}
              >
                <option value="size-desc">Size: largest first</option><option value="size-asc">
                  Size: smallest first
                </option><option value="date-desc">Modified: newest first</option><option
                  value="date-asc"
                >
                  Modified: oldest first
                </option><option value="name-asc">Path: A to Z</option>
              </select><Icon name="down" size={13} />
            </div>
          </div>

          <section class="file-panel" aria-label="Files">
            {#if view === 'quarantine'}
              <div class="quarantine-note flex items-center gap-2">
                <Icon name="shield" size={15} /><span>
                  Review only. Files stay in their original locations.
                </span>
              </div>
            {:else if category === 'folders'}
              <div class="quarantine-note flex items-center gap-2">
                <Icon name="folder" size={15} /><span>
                  Folder totals are for reference. Folders cannot be added to quarantine.
                </span>
              </div>
            {/if}
            <div
              bind:this={tableScroll}
              class="table-scroll"
              class:table-loading={loading && files.length > 0}
              aria-busy={loading}
            >
              {#if files.length > 0}
                <table>
                  <thead>
                    <tr>
                      <th class="checkbox-cell">
                        <label class="checkbox-target">
                          <input
                            type="checkbox"
                            aria-label="Select all eligible items on this page"
                            checked={allChecked}
                            disabled={!selectableFiles.length}
                            onchange={() =>
                              (selected = allChecked ? [] : selectableFiles.map((file) => file.id))}
                          />
                        </label>
                      </th><th>Name</th><th class="type-cell">Type</th><th class="size-cell">
                        Size
                      </th><th class="date-cell">Modified</th>
                    </tr>
                  </thead>
                  <tbody>
                    {#each files as file (file.id)}
                      <tr class:selected-row={selected.includes(file.id)}>
                        <td class="checkbox-cell">
                          {#if file.entry_kind !== 'folder'}
                            <label class="checkbox-target">
                              <input
                                type="checkbox"
                                aria-label={`Select ${displayName(file)}`}
                                checked={selected.includes(file.id)}
                                onchange={() => toggle(file.id)}
                              />
                            </label>
                          {/if}
                        </td>
                        <td>
                          <div class="file-name-cell flex items-center gap-3">
                            <span
                              class="file-icon"
                              style:color={categories.find((item) => item.id === file.category)
                                ?.color}
                            >
                              <Icon
                                name={categories.find((item) => item.id === file.category)?.icon ??
                                  'file'}
                                size={19}
                              />
                            </span>
                            <div class="file-text">
                              <div class="flex items-center gap-2">
                                {#if file.entry_kind === 'folder'}
                                  <span class="file-name" title={file.path}>
                                    {displayName(file)}
                                  </span>
                                {:else}
                                  <button
                                    class="file-name"
                                    title={file.path}
                                    onclick={() => toggle(file.id)}
                                  >
                                    {displayName(file)}
                                  </button>
                                {/if}
                                {#if file.in_quarantine}<span
                                    class="quarantine-mark"
                                    title="In quarantine"
                                  >
                                    <Icon name="shield" size={12} />
                                  </span>{/if}
                              </div>
                              <p class="file-path" title={file.path}>
                                {#if file.entry_kind === 'installation'}
                                  {file.source} · {file.contained_files.toLocaleString('en-US')}
                                  {file.contained_files === 1 ? 'file' : 'files'}
                                {:else if file.entry_kind === 'folder'}
                                  {file.path} · {file.contained_files.toLocaleString('en-US')}
                                  {file.contained_files === 1 ? 'file' : 'files'}
                                {:else}{parentPath(file.path)}{/if}
                              </p>
                            </div>
                          </div>
                        </td>
                        <td class="type-cell">
                          <span class="type-label">
                            {categories.find((item) => item.id === file.category)?.label ??
                              'Other files'}
                          </span>
                        </td><td class="size-cell file-size">
                          {formatBytes(file.size_bytes)}
                          {#if !file.measurement_complete}<span class="partial-size">
                              Partial size
                            </span>{/if}
                        </td><td class="date-cell file-date">
                          <span
                            title={file.entry_kind === 'folder'
                              ? 'Latest indexed file modification'
                              : undefined}
                          >
                            {date(file.modified_at)}
                          </span>
                        </td>
                      </tr>
                    {/each}
                  </tbody>
                </table>
              {:else}
                <div class="empty-state" data-testid="empty-state">
                  <div class="empty-illustration">
                    <Icon name={view === 'quarantine' ? 'shield' : 'folder'} size={32} /><span
                      class="empty-spark"
                    >
                      +
                    </span>
                  </div>
                  <h3>
                    {loading
                      ? 'Loading catalog…'
                      : view === 'quarantine'
                        ? 'Quarantine is empty'
                        : scanning
                          ? 'Finding your files…'
                          : category
                            ? 'No files in this category'
                            : 'No items cataloged'}
                  </h3>
                  <p>
                    {loading
                      ? ''
                      : view === 'quarantine'
                        ? 'Select items in the catalog to review them here.'
                        : scanning
                          ? 'Results will appear as files are found.'
                          : category
                            ? 'Run a scan to find files, or explore another category.'
                            : 'Run a scan to build the catalog.'}
                  </p>
                </div>
              {/if}
            </div>

            <footer class="table-footer flex items-center justify-between">
              <span>
                {filtered.file_count
                  ? `${page * (snapshot?.page_size ?? 200) + 1}–${Math.min((page + 1) * (snapshot?.page_size ?? 200), filtered.file_count)} of ${filtered.file_count.toLocaleString('en-US')} items`
                  : 'No items to display'}
              </span>
              <div class="flex items-center gap-2">
                <button
                  class="pagination-button"
                  aria-label="Previous page"
                  onclick={() => changePage(-1)}
                  disabled={loading || page === 0}
                >
                  <Icon name="left" size={15} />
                </button><span class="page-number">
                  {page + 1} / {Math.max(
                    1,
                    Math.ceil(filtered.file_count / (snapshot?.page_size ?? 200)),
                  )}
                </span><button
                  class="pagination-button"
                  aria-label="Next page"
                  onclick={() => changePage(1)}
                  disabled={loading ||
                    (page + 1) * (snapshot?.page_size ?? 200) >= filtered.file_count}
                >
                  <Icon name="right" size={15} />
                </button>
              </div>
            </footer>
          </section>
        </div>
        <CategoryTreemap
          totals={treemapTotals}
          active={view === 'catalog' ? category : null}
          phase={snapshot?.scan.phase ?? 'idle'}
          fileCount={total.file_count}
          totalBytes={total.total_bytes}
          onselect={(id) => navigate('catalog', id)}
        />
      </div>
    </div>
  </main>
  <section class="review-dock" aria-label="Selection and quarantine review">
    <div class="dock-selection">
      <h2>Selection</h2>
      <div class="selection-summary">
        <Icon name="check" size={16} />
        <span>
          {selected.length.toLocaleString('en-US')}
          {selected.length === 1 ? 'item' : 'items'} selected
        </span>
        <strong>{formatBytes(selectedSize)}</strong>
      </div>
      {#if selected.length > 0}
        <div class="selection-tools" data-testid="selection-bar">
          <button
            type="button"
            class="icon-button"
            onclick={() => (selected = [])}
            aria-label="Clear selection"
            title="Clear selection"
          >
            <Icon name="close" size={14} />
          </button>
          <button
            type="button"
            class="selection-action flex items-center gap-2"
            onclick={markSelection}
            disabled={mutating}
            data-testid="quarantine-action"
          >
            <Icon name={view === 'quarantine' ? 'undo' : 'shield'} size={15} />
            {mutating
              ? 'Saving…'
              : view === 'quarantine'
                ? 'Remove from quarantine'
                : 'Add to quarantine'}
          </button>
        </div>
      {/if}
    </div>
    <div class="dock-quarantine">
      <header class="dock-heading">
        <h2>
          <button type="button" class="dock-tab" onclick={() => navigate('quarantine')}>
            <Icon name="shield" size={16} />Quarantine (review)
          </button>
        </h2>
        <span>
          {quarantine.file_count.toLocaleString('en-US')} items · {formatBytes(
            quarantine.total_bytes,
          )}
        </span>
      </header>
      {#if view === 'quarantine' || !reviewItems.length}
        <p class="dock-empty">
          {view === 'quarantine' && quarantine.file_count
            ? 'Review items in the table above.'
            : reviewLoading
              ? 'Loading…'
              : reviewError
                ? 'Open Quarantine to review items.'
                : 'No items in quarantine.'}
        </p>
      {:else}
        <div class="dock-scroll">
          <table class="dock-table" aria-label="Quarantine preview">
            <thead>
              <tr>
                <th>Name</th>
                <th>Type</th>
                <th class="dock-size">Size</th>
                <th>Original location</th>
              </tr>
            </thead>
            <tbody>
              {#each reviewItems as file (file.id)}
                {@const item = categories.find((category) => category.id === file.category)}
                <tr>
                  <td>
                    <div class="dock-name">
                      <span class="dock-file-icon" style:color={item?.color}>
                        <Icon name={item?.icon ?? 'file'} size={15} />
                      </span>
                      <span title={displayName(file)}>{displayName(file)}</span>
                    </div>
                  </td>
                  <td>{item?.label ?? 'Other files'}</td>
                  <td class="dock-size">
                    {formatBytes(file.size_bytes)}
                    {#if !file.measurement_complete}<span class="partial-size">
                        Partial size
                      </span>{/if}
                  </td>
                  <td title={file.path}>{file.path}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    </div>
  </section>

  <footer class="status-bar flex items-center justify-between" aria-label="Scan summary">
    <span class="flex items-center gap-2">
      <span class="status-dot" class:scanning></span><span role="status">
        {statusLabel}
      </span>{#if snapshot && snapshot.scan.discovered > 0}<span class="status-detail">
          · {snapshot.scan.discovered.toLocaleString('en-US')} discovered this scan
        </span>{/if}
    </span>
    {#if snapshot?.scan.skipped}
      <span class="skipped-count">
        {snapshot.scan.skipped.toLocaleString('en-US')} paths skipped
      </span>
    {/if}
  </footer>
  {#if !windowMaximized}
    <button
      type="button"
      class="window-resize"
      title="Drag to resize, or focus and use the arrow keys"
      aria-label="Resize window with arrow keys"
      onpointerdown={startResize}
      onpointermove={moveResize}
      onpointerup={() => (resizeOrigin = null)}
      onlostpointercapture={() => (resizeOrigin = null)}
      onkeydown={keyboardResize}
    >
      <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 13L13 3m-6 10l6-6m-2 6l2-2" /></svg>
    </button>
  {/if}
</div>
