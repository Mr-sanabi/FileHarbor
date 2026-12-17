<script lang="ts">
  import { onMount } from 'svelte';
  import FileTree from './lib/FileTree.svelte';
  import FileFilter from './lib/FileFilter.svelte';
  import DuplicateSearch from './lib/DuplicateSearch.svelte';
  import { afterDesktopPaint, desktopBenchmark, desktopTree } from './lib/desktop-tree';
  import type { ScanStatus } from './lib/desktop-tree';
  import { numberLabel, sizeLabel } from './lib/file-tree';
  import type { ReadChildren, TreeChanges, TreeEntry } from './lib/file-tree';

  const sampleMode = import.meta.env.DEV && !window.pywebview;
  const initialPollDelay = 40;
  const pollInterval = 200;
  const idle: ScanStatus = {
    generation: 0,
    revision: 0,
    phase: 'idle',
    scanner: null,
    scanner_fallback: null,
    path: '',
    root: null,
    files: 0,
    folders: 0,
    errors: 0,
    skipped: 0,
    error: null,
    warnings: [],
  };
  let scan = $state.raw(idle);
  let readChildren = $state.raw<ReadChildren>(async () => ({ revision: 0, total: 0, items: [] }));
  let updates = $state.raw<TreeChanges | null>(null);
  let sampleRoots = $state.raw<readonly { id: string; label: string }[]>([]);
  let sampleDirectory = '';
  let selectedName = $state('');
  let selectedFolder = $state.raw<TreeEntry | null>(null);
  let visibleTool = $state<'format' | 'duplicates' | null>(null);
  let filterFolder = $derived(selectedFolder ?? scan.root);
  let menu: HTMLDivElement;
  let menuButton: HTMLButtonElement;
  let menuTarget = $state.raw<{ generation: number; id: number; directory: boolean } | null>(null);
  let nativeContext = false;
  let nativeMenuOpen = false;
  let busy = $state(false);
  let cancelling = $state(false);
  let message = $state('');
  let pageError = $state('');
  let timer: ReturnType<typeof setTimeout>;
  let scanStarting = $state(false);
  let elapsedMs = $state<number | null>(null);
  let scanStartedAt: number | null = null;
  let clockInterval: ReturnType<typeof setInterval>;
  let version = 0;
  let disposed = false;
  let appliedRevision = 0;
  let benchmark: Awaited<ReturnType<typeof desktopBenchmark>>;
  let benchmarkSettled = false;
  let benchmarkObserver: MutationObserver | undefined;

  function reportDesktopReady(status: ScanStatus) {
    const report = benchmark;
    if (!report || benchmarkSettled) return;
    if (status.phase === 'failed' || status.phase === 'cancelled') {
      benchmarkSettled = true;
      void report('failed', status.error ?? status.phase);
    } else if (status.phase === 'completed' && status.root) {
      const { id, childCount } = status.root;
      const checkRows = () => {
        if (!document.getElementById(`tree-row-${id}`)) return;
        if (childCount && !document.querySelector('.file-tree tr[aria-level="2"]')) return;
        benchmarkObserver?.disconnect();
        benchmarkSettled = true;
        void afterDesktopPaint().then(() => report('ui_ready'));
      };
      benchmarkObserver = new MutationObserver(checkRows);
      benchmarkObserver.observe(document.body, { childList: true, subtree: true, attributes: true });
      checkRows();
    }
  }

  function describe(error: unknown) {
    return error instanceof Error ? error.message : 'The directory operation failed.';
  }

  function showMenu(event: MouseEvent | KeyboardEvent, id: number, directory: boolean) {
    event.preventDefault();
    const anchor = (event.currentTarget as HTMLElement).getBoundingClientRect();
    const pointer =
      (event instanceof MouseEvent && event.detail !== 0) || event.type === 'contextmenu';
    const x = pointer && event instanceof MouseEvent ? event.clientX : anchor.left;
    const y = pointer && event instanceof MouseEvent ? event.clientY : anchor.bottom;
    if (nativeContext) {
      void openNativeMenu(id, x, y, event instanceof MouseEvent && event.shiftKey);
      return;
    }
    menuTarget = { generation: scan.generation, id, directory };
    menu.style.left = `${Math.max(4, Math.min(x, window.innerWidth - 214))}px`;
    menu.style.top = `${Math.max(4, Math.min(y, window.innerHeight - 44))}px`;
    if (!menu.matches(':popover-open')) menu.showPopover();
    menuButton.focus();
  }

  async function openNativeMenu(id: number, x: number, y: number, extended: boolean) {
    if (nativeMenuOpen) return;
    nativeMenuOpen = true;
    const generation = scan.generation;
    const scale = window.devicePixelRatio || 1;
    try {
      const result = await desktopTree.contextMenu(generation, id, Math.round(x * scale), Math.round(y * scale), extended);
      if (result === 'changed' && scan.generation === generation) message = 'Refresh to see filesystem changes.';
    } catch (error) {
      if (scan.generation === generation) message = describe(error);
    } finally {
      nativeMenuOpen = false;
    }
  }

  async function openLocation() {
    if (!menuTarget) return;
    const target = menuTarget;
    menu.hidePopover();
    message = '';
    try {
      await desktopTree.showInExplorer(target.generation, target.id);
    } catch (error) {
      if (scan.generation === target.generation) message = describe(error);
    }
  }

  function publish(status: ScanStatus) {
    scanStarting = false;
    if (status.phase !== 'scanning') cancelling = false;
    scan = status;
    if (status.phase !== 'scanning') finishScanClock();
    reportDesktopReady(status);
  }

  function updateScanClock() {
    if (scanStartedAt !== null) elapsedMs = performance.now() - scanStartedAt;
  }

  function finishScanClock() {
    updateScanClock();
    clearInterval(clockInterval);
    scanStartedAt = null;
  }

  function elapsedLabel(milliseconds: number) {
    const tenths = Math.floor(milliseconds / 100);
    const minutes = String(Math.floor(tenths / 600)).padStart(2, '0');
    const seconds = String(Math.floor(tenths / 10) % 60).padStart(2, '0');
    return `${minutes}:${seconds}.${tenths % 10}`;
  }

  function schedulePoll(delay = pollInterval, nextDelay = pollInterval) {
    clearTimeout(timer);
    if (!disposed && scan.phase === 'scanning')
      timer = setTimeout(() => void poll(nextDelay), delay);
  }

  async function poll(nextDelay: number) {
    const request = version;
    try {
      const current = await desktopTree.status();
      if (disposed || version !== request || current.generation !== scan.generation) return;
      if (current.revision !== appliedRevision) {
        const change = await desktopTree.changes(current.generation, appliedRevision);
        if (disposed || version !== request) return;
        updates = change;
        appliedRevision = change.revision;
      }
      publish(current);
      message = '';
    } catch (error) {
      if (version === request && !disposed) message = describe(error);
    } finally {
      if (version === request) schedulePoll(nextDelay);
    }
  }

  async function start(path: string) {
    const request = ++version;
    clearTimeout(timer);
    clearInterval(clockInterval);
    scanStarting = true;
    elapsedMs = 0;
    scanStartedAt = performance.now();
    clockInterval = setInterval(updateScanClock, 100);
    const result = await desktopTree.start(path).catch((error: unknown) => {
      if (request === version) {
        scanStarting = false;
        finishScanClock();
        schedulePoll();
      }
      throw error;
    });
    if (disposed || request !== version) return;
    selectedName = '';
    selectedFolder = null;
    menu.hidePopover();
    pageError = '';
    message = '';
    updates = null;
    readChildren = desktopTree.children(result.generation);
    appliedRevision = result.revision;
    publish(result);
    // Let quick scans show results early, then return to the regular cadence.
    schedulePoll(initialPollDelay, pollInterval - initialPollDelay);
  }

  async function chooseDirectory() {
    busy = true;
    message = '';
    try {
      const path = await desktopTree.pickDirectory();
      if (path && !disposed) await start(path);
    } catch (error) {
      message = describe(error);
    } finally {
      busy = false;
    }
  }

  async function refreshOrStop() {
    if (!scan.path) return;
    if (sampleMode) {
      await loadSample(sampleDirectory);
      return;
    }
    busy = true;
    message = '';
    try {
      if (scan.phase === 'scanning') {
        cancelling = true;
        // The serialized poll owns snapshots and their change-log cursor.
        await desktopTree.cancel(scan.generation);
      } else {
        await start(scan.path);
      }
    } catch (error) {
      message = describe(error);
      cancelling = false;
    } finally {
      busy = false;
    }
  }

  async function loadSample(id: string) {
    const { mockTree, mockPageReader } = await import('./lib/mock-tree');
    const root = await mockTree.load(id);
    sampleRoots = mockTree.roots;
    sampleDirectory = id;
    selectedName = '';
    selectedFolder = null;
    readChildren = mockPageReader(root);
    publish({
      ...idle,
      generation: scan.generation + 1,
      phase: 'completed',
      path: root.name,
      root,
      folders: root.folders,
      files: root.files,
    });
  }

  onMount(() => {
    busy = true;
    void (async () => {
      try {
        if (sampleMode) {
          const { mockTree } = await import('./lib/mock-tree');
          await loadSample(mockTree.roots[0].id);
        } else {
          const [path, enabled] = await Promise.all([desktopTree.initialPath(), desktopTree.nativeContextEnabled()]);
          nativeContext = enabled;
          benchmark = await desktopBenchmark();
          if (benchmark) {
            await afterDesktopPaint();
            await benchmark('window_ready');
          }
          if (path && !disposed) await start(path);
        }
      } catch (error) {
        message = describe(error);
        if (benchmark) void benchmark('failed', message);
      } finally {
        busy = false;
      }
    })();
    return () => {
      disposed = true;
      clearTimeout(timer);
      clearInterval(clockInterval);
      version += 1;
    };
  });

  const phaseLabel = $derived(
    scanStarting
      ? 'Starting scan…'
      : scan.phase === 'idle'
        ? 'Choose a directory to scan'
        : scan.phase === 'scanning'
          ? cancelling
            ? 'Stopping scan…'
            : 'Scanning…'
          : scan.phase === 'completed'
            ? 'Scan complete'
            : scan.phase === 'cancelled'
              ? 'Scan stopped · partial result'
              : 'Scan failed',
  );
  const statusText = $derived(message || scan.error || pageError || phaseLabel);
</script>

<div class="workspace">
  <header class="toolbar" aria-label="Directory tools">
    {#if sampleMode}
      <select
        class="toolbar-control directory-select"
        aria-label="Select Directory"
        disabled={busy}
        onchange={(event) => {
          const id = event.currentTarget.value;
          event.currentTarget.value = '';
          if (id) void loadSample(id);
        }}
      >
        <option value="" selected disabled>Select Directory</option>
        {#each sampleRoots as item (item.id)}
          <option value={item.id}>{item.label}</option>
        {/each}
      </select>
    {:else}
      <button
        class="toolbar-control directory-select"
        type="button"
        disabled={busy}
        onclick={chooseDirectory}
      >
        Select Directory
      </button>
    {/if}
    <button
      class="toolbar-control"
      type="button"
      disabled={busy || cancelling || !scan.path}
      onclick={refreshOrStop}
    >
      {scan.phase === 'scanning' ? 'Stop' : 'Refresh'}
    </button>
    {#if !sampleMode}
      <button
        class="toolbar-control"
        type="button"
        aria-pressed={visibleTool === 'format'}
        disabled={busy || scan.phase !== 'completed'}
        onclick={() => (visibleTool = visibleTool === 'format' ? null : 'format')}
      >
        Find files
      </button>
      <button
        class="toolbar-control"
        type="button"
        aria-pressed={visibleTool === 'duplicates'}
        disabled={busy || scan.phase !== 'completed'}
        onclick={() => (visibleTool = visibleTool === 'duplicates' ? null : 'duplicates')}
      >
        Find duplicates
      </button>
    {/if}
  </header>

  <main
    class="tree-pane"
    class:with-filter={visibleTool !== null && scan.phase === 'completed'}
    aria-label="File system"
  >
    {#key scan.generation}
      <FileTree
        root={scan.root}
        {readChildren}
        {updates}
        onselection={(entry) => {
          selectedName = entry.name;
          if (entry.kind === 'directory') selectedFolder = entry;
        }}
        oncontext={sampleMode
          ? undefined
          : (event, entry) => showMenu(event, Number(entry.id), entry.kind === 'directory')}
        onerror={(error) => (pageError = error)}
      />
      {#if visibleTool === 'format' && scan.phase === 'completed' && filterFolder}
        {#key filterFolder.id}
          <FileFilter
            generation={scan.generation}
            folder={filterFolder}
            oncontext={(event, file) => showMenu(event, file.id, false)}
          />
        {/key}
      {:else if visibleTool === 'duplicates' && scan.phase === 'completed' && scan.root}
        <DuplicateSearch
          generation={scan.generation}
          root={scan.root}
          folder={selectedFolder}
          oncontext={(event, file) => showMenu(event, file.id, false)}
        />
      {/if}
    {/key}
  </main>

  <div class="explorer-menu" aria-label="File actions" popover="auto" bind:this={menu}>
    <button type="button" bind:this={menuButton} onclick={openLocation}>
      {menuTarget?.directory ? 'Open folder' : 'Show in Explorer'}
    </button>
  </div>

  <footer class="status-bar">
    <span role="status" title={statusText}>{statusText}</span>
    {#if elapsedMs !== null}
      <span class="scan-elapsed" title="Elapsed scan time">{elapsedLabel(elapsedMs)}</span>
    {/if}
    {#if scan.path}<span class="status-selection" title={scan.path}>{scan.path}</span>{/if}
    {#if scan.generation}
      <span>{numberLabel(scan.files)} files</span>
      <span>{numberLabel(scan.folders)} folders</span>
      <span>
        {sizeLabel(scan.root?.size ?? null)} total{scan.root?.partial ? ' (partial)' : ''}
      </span>
    {/if}
    {#if scan.errors}
      <span title={scan.warnings.map(({ message }) => message).join('\n')}>
        {numberLabel(scan.errors)} issues
      </span>
    {/if}
    {#if scan.skipped}<span>{numberLabel(scan.skipped)} skipped</span>{/if}
    {#if selectedName}<span class="status-selection" title={selectedName}>{selectedName}</span>{/if}
    {#if sampleMode}
      <span class="status-source">Sample data</span>
    {:else if scan.scanner || scan.mft_reader}
      <span class="status-source" title={scan.scanner_fallback ?? undefined}>
        Scanner: {scan.scanner ?? 'MFT'}{scan.mft_reader ? ` (${scan.mft_reader})` : ''}
        {#if scan.scanner_fallback}
          · MFT fallback: {scan.scanner_fallback}{/if}
      </span>
    {/if}
  </footer>
</div>
