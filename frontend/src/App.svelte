<script lang="ts">
  import { onMount } from 'svelte';
  import FileTree from './lib/FileTree.svelte';
  import { desktopTree } from './lib/desktop-tree';
  import type { ScanStatus } from './lib/desktop-tree';
  import { numberLabel, sizeLabel } from './lib/file-tree';
  import type { ReadChildren, TreeChanges } from './lib/file-tree';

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
  let busy = $state(false);
  let cancelling = $state(false);
  let message = $state('');
  let pageError = $state('');
  let timer: ReturnType<typeof setTimeout>;
  let version = 0;
  let disposed = false;
  let appliedRevision = 0;

  function describe(error: unknown) {
    return error instanceof Error ? error.message : 'The directory operation failed.';
  }

  function publish(status: ScanStatus) {
    if (status.phase !== 'scanning') cancelling = false;
    scan = status;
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
    const result = await desktopTree.start(path).catch((error: unknown) => {
      if (request === version) schedulePoll();
      throw error;
    });
    if (disposed || request !== version) return;
    selectedName = '';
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
          const path = await desktopTree.initialPath();
          if (path && !disposed) await start(path);
        }
      } catch (error) {
        message = describe(error);
      } finally {
        busy = false;
      }
    })();
    return () => {
      disposed = true;
      clearTimeout(timer);
      version += 1;
    };
  });

  const phaseLabel = $derived(
    scan.phase === 'idle'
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
  </header>

  <main class="tree-pane" aria-label="File system">
    {#key scan.generation}
      <FileTree
        root={scan.root}
        {readChildren}
        {updates}
        onselection={(name) => (selectedName = name)}
        onerror={(error) => (pageError = error)}
      />
    {/key}
  </main>

  <footer class="status-bar">
    <span role="status" title={statusText}>{statusText}</span>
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
    {:else if scan.scanner}
      <span class="status-source" title={scan.scanner_fallback ?? undefined}>
        Scanner: {scan.scanner}
        {#if scan.scanner_fallback}
          · MFT fallback: {scan.scanner_fallback}{/if}
      </span>
    {/if}
  </footer>
</div>
