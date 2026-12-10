<script lang="ts">
  import { onMount, tick } from 'svelte';
  import FileTree from './lib/FileTree.svelte';
  import Icon from './lib/Icon.svelte';
  import { api } from './lib/api';
  import { categories, displayName, parentPath, formatBytes } from './lib/types';
  import type { Category, CatalogOptions, Snapshot, SortField, View } from './lib/types';

  let snapshot = $state<Snapshot | null>(null);
  let view = $state<View>('catalog');
  let showTree = $state(false);
  let category = $state<Category | null>(null);
  let sort = $state('size-desc');
  let page = $state(0);
  let selected = $state<number[]>([]);
  let loading = $state(true);
  let mutating = $state(false);
  let stopping = $state(false);
  let error = $state('');
  let requestVersion = 0;
  let fetching = false;
  let tableScroll = $state<HTMLDivElement>();
  let polling = false;
  const dateFormat = new Intl.DateTimeFormat('en-GB', {
    day: '2-digit',
    month: 'short',
    year: 'numeric',
  });

  const files = $derived(snapshot?.files ?? []);
  const scanning = $derived(snapshot?.scan.phase === 'scanning');
  const total = $derived(snapshot?.overall ?? { file_count: 0, total_bytes: 0 });
  const quarantine = $derived(snapshot?.quarantine ?? { file_count: 0, total_bytes: 0 });
  const filtered = $derived(snapshot?.filtered ?? { file_count: 0, total_bytes: 0 });
  const activeCategory = $derived(categories.find((item) => item.id === category));
  const title = $derived(
    showTree
      ? 'File tree'
      : view === 'quarantine'
        ? 'Quarantine'
        : (activeCategory?.label ?? 'All items'),
  );
  const allChecked = $derived(
    files.length > 0 && files.every((file) => selected.includes(file.id)),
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
            : 'Ready when you are',
  );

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
      page = next.page;
      selected = selected.filter((id) =>
        next.files.some((file) => file.id === id && file.path === selectedPaths.get(id)),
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
    showTree = false;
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
        await api.startScan();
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
      else if (update.revision === snapshot.revision) snapshot = { ...snapshot, scan: update.scan };
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      polling = false;
    }
  }

  onMount(() => {
    void refresh();
    const timer = setInterval(() => {
      if (scanning) void pollProgress();
    }, 650);
    return () => {
      clearInterval(timer);
      requestVersion++;
    };
  });
</script>

<svelte:head><title>{title} — FileHarbor</title></svelte:head>

<div class="workspace">
  <aside class="sidebar">
    <div class="brand flex items-center gap-3">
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
    <div class="workspace-label flex items-center gap-2">
      <span class="tiny-dot"></span> Personal workspace
    </div>

    <nav aria-label="File categories" class="navigation">
      <p class="nav-caption">WORKSPACE</p>
      <button
        class:active={!showTree && view === 'catalog' && !category}
        onclick={() => navigate('catalog')}
      >
        <Icon name="grid" /><span>All items</span><span class="nav-count">
          {total.file_count.toLocaleString('en-US')}
        </span>
      </button>
      <button
        class:active={showTree}
        onclick={() => {
          showTree = true;
        }}
      >
        <Icon name="folder" /><span>File tree</span>
      </button>
      <p class="nav-caption categories-caption">CATEGORIES</p>
      {#each categories as item}
        <button
          class:active={!showTree && view === 'catalog' && category === item.id}
          onclick={() => navigate('catalog', item.id)}
        >
          <span class="category-icon" style:color={item.color}>
            <Icon name={item.icon} size={17} />
          </span>
          <span>{item.label}</span><span class="nav-count">
            {categoryCount(item.id).toLocaleString('en-US')}
          </span>
        </button>
      {/each}
      <div class="nav-divider"></div>
      <button
        class:active={!showTree && view === 'quarantine'}
        onclick={() => navigate('quarantine')}
      >
        <Icon name="shield" /><span>Quarantine</span>
        <span class="nav-count" class:quarantine-count={quarantine.file_count > 0}>
          {quarantine.file_count.toLocaleString('en-US')}
        </span>
      </button>
    </nav>

    <div class="sidebar-bottom">
      <div
        class="device flex items-center gap-3"
        title={snapshot?.roots.join('\n') ?? 'Local files'}
      >
        <div class="device-icon"><Icon name="drive" size={19} /></div>
        <div>
          <p>This computer</p>
          <span>Local file catalog</span>
        </div>
        <span class="tiny-dot"></span>
      </div>
      <div class="sidebar-foot flex items-center justify-between">
        <span>Made for a little more clarity.</span><span class="version">0.1</span>
      </div>
    </div>
  </aside>

  <main>
    <header class="topbar flex items-center justify-between">
      <div class="breadcrumb flex items-center gap-2">
        <Icon name="folder" size={15} /><span>Workspace</span><span class="breadcrumb-slash">
          /
        </span><span>{title}</span>
      </div>
      <div class="local-label flex items-center gap-2">
        <span class="tiny-dot"></span> On this device
      </div>
    </header>

    <div class="main-content">
      <section class="page-heading flex items-center justify-between">
        <div>
          <p class="eyebrow">A PLACE FOR EVERYTHING</p>
          <h1>{title}</h1>
          <p class="page-description">
            {showTree
              ? 'Browse cataloged files by their original folders.'
              : view === 'quarantine'
                ? 'A second look before you let anything go.'
                : 'Understand your files. Make room for what matters.'}
          </p>
        </div>
        <button
          class="primary-button flex items-center gap-2"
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
      </section>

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

      {#if showTree}
        {#if scanning}
          <div class="notice" role="status">The tree will be available when scanning stops.</div>
        {:else if snapshot}
          <FileTree />
        {/if}
      {:else}
        <section class="stats-grid" aria-label="Catalog summary">
          <div class="stat-card">
            <div class="stat-label flex items-center justify-between">
              <span>Catalog size</span><Icon name="drive" size={16} />
            </div>
            <div class="stat-value">{formatBytes(total.total_bytes)}</div>
            <p>Across cataloged items</p>
          </div>
          <div class="stat-card">
            <div class="stat-label flex items-center justify-between">
              <span>Items indexed</span><Icon name="file" size={16} />
            </div>
            <div class="stat-value">{total.file_count.toLocaleString('en-US')}</div>
            <p>{snapshot?.categories.length ?? 0} categories represented</p>
          </div>
          <button class="stat-card quarantine-stat" onclick={() => navigate('quarantine')}>
            <div class="stat-label flex items-center justify-between">
              <span>In quarantine</span><Icon name="shield" size={16} />
            </div>
            <div class="stat-value">{formatBytes(quarantine.total_bytes)}</div>
            <p>
              {quarantine.file_count.toLocaleString('en-US')} items awaiting your review
              <span>↗</span>
            </p>
          </button>
        </section>

        <section class="distribution" aria-label="File size distribution">
          <div class="flex items-center justify-between">
            <h2>Space by category</h2>
            <span class="distribution-note">Based on cataloged items</span>
          </div>
          <div class="distribution-bar" class:empty={total.total_bytes === 0}>
            {#each categories as item}
              {#if categorySize(item.id) > 0}
                <button
                  style:background={item.color}
                  style:flex-grow={categorySize(item.id)}
                  title={`${item.label}: ${formatBytes(categorySize(item.id))}`}
                  aria-label={`View ${item.label}`}
                  onclick={() => navigate('catalog', item.id)}
                ></button>
              {/if}
            {/each}
          </div>
          <div class="distribution-legend flex flex-wrap items-center">
            {#each categories as item}
              <button
                onclick={() => navigate('catalog', item.id)}
                class:legend-muted={categoryCount(item.id) === 0}
              >
                <span class="legend-dot" style:background={item.color}></span>{item.label}<span
                  class="legend-size"
                >
                  {formatBytes(categorySize(item.id))}
                </span>
              </button>
            {/each}
          </div>
        </section>

        <section class="file-panel" aria-label="Files">
          <div class="table-toolbar flex items-center justify-between">
            <div class="flex items-center gap-2">
              <h2>
                {view === 'quarantine'
                  ? 'Review queue'
                  : activeCategory
                    ? `${activeCategory.label}`
                    : 'Catalog items'}
              </h2>
              <span class="count-badge">{filtered.file_count.toLocaleString('en-US')}</span>
            </div>
            <div class="sort-control flex items-center gap-2">
              <span>Sort by</span><select
                aria-label="Sort files"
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

          {#if view === 'quarantine'}
            <div class="quarantine-note flex items-center gap-2">
              <Icon name="shield" size={15} /><span>
                This is a review list. Your files stay in their original locations.
              </span>
            </div>
          {/if}
          {#if selected.length > 0}
            <div
              class="selection-bar flex items-center justify-between"
              data-testid="selection-bar"
            >
              <div class="flex items-center gap-2">
                <button
                  class="icon-button"
                  onclick={() => (selected = [])}
                  aria-label="Clear selection"
                >
                  <Icon name="close" size={14} />
                </button><strong>{selected.length} selected</strong><span>·</span><span>
                  {formatBytes(selectedSize)}
                </span>
              </div>
              <button
                class="selection-action flex items-center gap-2"
                onclick={markSelection}
                disabled={mutating}
                data-testid="quarantine-action"
              >
                <Icon name={view === 'quarantine' ? 'undo' : 'shield'} size={15} />{mutating
                  ? 'Saving…'
                  : view === 'quarantine'
                    ? 'Remove from quarantine'
                    : 'Add to quarantine'}
              </button>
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
                      <input
                        type="checkbox"
                        aria-label="Select all items on this page"
                        checked={allChecked}
                        onchange={() => (selected = allChecked ? [] : files.map((file) => file.id))}
                      />
                    </th><th>Name</th><th class="type-cell">Type</th><th class="size-cell">
                      Size
                    </th><th class="date-cell">Modified</th>
                  </tr>
                </thead>
                <tbody>
                  {#each files as file (file.id)}
                    <tr class:selected-row={selected.includes(file.id)}>
                      <td class="checkbox-cell">
                        <input
                          type="checkbox"
                          aria-label={`Select ${displayName(file)}`}
                          checked={selected.includes(file.id)}
                          onchange={() => toggle(file.id)}
                        />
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
                              <button
                                class="file-name"
                                title={file.path}
                                onclick={() => toggle(file.id)}
                              >
                                {displayName(file)}
                              </button>{#if file.in_quarantine}<span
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
                                {#if !file.measurement_complete}
                                  · Partial size{/if}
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
                      </td><td class="size-cell file-size">{formatBytes(file.size_bytes)}</td><td
                        class="date-cell file-date"
                      >
                        {date(file.modified_at)}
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
                    ? 'Opening your workspace…'
                    : view === 'quarantine'
                      ? 'Nothing set aside. Yet.'
                      : scanning
                        ? 'Finding your files…'
                        : category
                          ? 'No files in this category'
                          : 'A clearer picture starts here.'}
                </h3>
                <p>
                  {loading
                    ? 'Getting your catalog ready.'
                    : view === 'quarantine'
                      ? 'Select files in your catalog to add them here for a second look.'
                      : scanning
                        ? 'Categories will fill as files are discovered.'
                        : category
                          ? 'Run a scan to find files, or explore another category.'
                          : 'Scan your computer to see your files, grouped by type.\nYour files stay right where they are.'}
                </p>
                {#if !loading && !scanning && view === 'catalog' && !category}<button
                    class="empty-scan flex items-center gap-2"
                    onclick={scan}
                    disabled={mutating}
                  >
                    Start your first scan <Icon name="arrow" size={16} />
                  </button>{/if}
              </div>
            {/if}
          </div>

          <footer class="table-footer flex items-center justify-between">
            <span>
              {filtered.file_count
                ? `${page * (snapshot?.page_size ?? 200) + 1}–${Math.min((page + 1) * (snapshot?.page_size ?? 200), filtered.file_count)} of ${filtered.file_count.toLocaleString('en-US')} items`
                : 'No items to display'}<span class="footer-dot">·</span>{formatBytes(
                filtered.total_bytes,
              )}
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
      {/if}
      <footer class="status-bar flex items-center justify-between">
        <span class="flex items-center gap-2">
          <span class="status-dot" class:scanning
          ></span>{statusLabel}{#if snapshot && snapshot.scan.discovered > 0}<span
              class="status-detail"
            >
              · {snapshot.scan.discovered.toLocaleString('en-US')} discovered this scan
            </span>{/if}
        </span><span>
          {#if snapshot?.scan.skipped}{snapshot.scan.skipped.toLocaleString('en-US')} paths skipped ·
          {/if}A little less clutter. A little more focus.
        </span>
      </footer>
    </div>
    {#if scanning}<div class="scan-line"></div>{/if}
  </main>
</div>
