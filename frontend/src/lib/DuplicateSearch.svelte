<script lang="ts">
  import { onDestroy } from 'svelte';
  import { desktopTree } from './desktop-tree';
  import type { DuplicateGroup, DuplicateResults, FileMatch } from './desktop-tree';
  import { numberLabel, sizeLabel } from './file-tree';
  import type { TreeEntry } from './file-tree';

  let { generation, root, folder, oncontext }: {
    generation: number;
    root: TreeEntry;
    folder: TreeEntry | null;
    oncontext: (event: MouseEvent | KeyboardEvent, file: FileMatch) => void;
  } = $props();

  const groupPageSize = 32;
  const pathPageSize = 64;
  let scope = $state<'scan' | 'folder'>('scan');
  let result = $state.raw<DuplicateResults | null>(null);
  let error = $state('');
  let resultScope = $state('');
  let starting = $state(false);
  let stopping = $state(false);
  let paging = $state(false);
  let offset = $state(0);
  let details = $state.raw<{ group: DuplicateGroup; offset: number; paths: FileMatch[] } | null>(null);
  let searching = $derived(starting || result?.phase === 'searching');
  let id: number | null = null;
  let timer: ReturnType<typeof setTimeout>;
  let disposed = false;
  let memberRequest = 0;

  function describe(failure: unknown) {
    return failure instanceof Error ? failure.message : 'Duplicate search failed.';
  }

  function closeDetails() {
    details = null;
    memberRequest += 1;
  }

  async function read(searchId: number, at: number) {
    try {
      const current = await desktopTree.readDuplicates(generation, searchId, at);
      if (disposed || id !== searchId) return;
      result = current;
      offset = at;
      if (current.phase === 'searching') timer = setTimeout(() => void read(searchId, 0), 200);
      else stopping = false;
    } catch (failure) {
      if (disposed || id !== searchId) return;
      error = describe(failure);
      if (!result || result.phase === 'searching') {
        result = null;
        stopping = false;
        void desktopTree.cancelDuplicates(generation, searchId).catch(() => undefined);
      }
    }
  }

  async function start() {
    const target = scope === 'scan' ? root : folder;
    if (!target || searching || paging) return;
    clearTimeout(timer);
    closeDetails();
    starting = true;
    stopping = false;
    result = null;
    error = '';
    resultScope = scope === 'scan' ? 'Entire scan' : target.name;
    try {
      id = await desktopTree.startDuplicates(generation, target.id);
      if (disposed) {
        await desktopTree.cancelDuplicates(generation, id).catch(() => undefined);
        return;
      }
      await read(id, 0);
    } catch (failure) {
      if (!disposed) error = describe(failure);
    } finally {
      starting = false;
    }
  }

  async function stop() {
    if (id === null || stopping) return;
    stopping = true;
    try {
      await desktopTree.cancelDuplicates(generation, id);
    } catch (failure) {
      if (!disposed && result?.phase === 'searching') {
        error = describe(failure);
        stopping = false;
      }
    }
  }

  async function showPage(at: number) {
    if (id === null || paging) return;
    paging = true;
    error = '';
    closeDetails();
    await read(id, at);
    paging = false;
  }

  async function showPaths(group: DuplicateGroup, at: number) {
    if (id === null) return;
    const searchId = id;
    const request = ++memberRequest;
    error = '';
    try {
      const paths = await desktopTree.duplicateFiles(generation, searchId, group.id, at);
      if (!disposed && id === searchId && request === memberRequest) details = { group, offset: at, paths };
    } catch (failure) {
      if (!disposed && id === searchId && request === memberRequest) error = describe(failure);
    }
  }

  onDestroy(() => {
    disposed = true;
    clearTimeout(timer);
    if (id !== null && searching) void desktopTree.cancelDuplicates(generation, id).catch(() => undefined);
  });
</script>

<section class="filter-panel duplicate-panel" aria-label="Find duplicates">
  <form class="filter-controls" onsubmit={(event) => { event.preventDefault(); void start(); }}>
    <select class="toolbar-control" aria-label="Duplicate search scope" bind:value={scope} disabled={searching}>
      <option value="scan">Entire scan</option>
      <option value="folder" disabled={!folder}>Selected folder and subfolders</option>
    </select>
    <strong title={(scope === 'scan' ? root : folder)?.name}>
      {(scope === 'scan' ? root : folder)?.name}
    </strong>
    <button class="toolbar-control" type="submit" disabled={searching || paging || (scope === 'folder' && !folder)}>
      Search
    </button>
    {#if searching}
      <button class="toolbar-control" type="button" disabled={starting || stopping} onclick={stop}>Cancel</button>
    {/if}
  </form>
  <div class="filter-scroll">
    <table class="file-tree filter-table duplicate-table" aria-label="Duplicate groups">
      <thead><tr><th scope="col">Copies</th><th scope="col">File size</th><th scope="col">Allocated</th></tr></thead>
      <tbody>
        {#each result?.groups ?? [] as group (group.id)}
          <tr class="duplicate-group">
            <td>
              <button
                type="button"
                class="filter-file"
                aria-expanded={details?.group.id === group.id}
                disabled={paging}
                onclick={() => details?.group.id === group.id ? closeDetails() : void showPaths(group, 0)}
              >
                {numberLabel(group.copies)} copies{group.paths !== group.copies ? ` · ${numberLabel(group.paths)} paths` : ''}
              </button>
            </td>
            <td>{sizeLabel(group.size)}</td>
            <td>{sizeLabel(group.allocated)}{group.allocated_partial ? ' (partial)' : ''}</td>
          </tr>
          {#if details?.group.id === group.id}
            {@const page = details}
            <tr>
              <td colspan="3">
                <ul class="duplicate-paths" aria-label="Paths in group">
                  {#each page.paths as file (file.id)}
                    <li oncontextmenu={(event) => oncontext(event, file)}>
                      <button
                        type="button"
                        class="filter-file"
                        title={file.path}
                        onclick={(event) => oncontext(event, file)}
                        onkeydown={(event) => {
                          if (event.key === 'ContextMenu' || (event.shiftKey && event.key === 'F10'))
                            oncontext(event, file);
                        }}
                      >{file.path}</button>
                    </li>
                  {/each}
                </ul>
                {#if group.paths > page.paths.length}
                  <div class="filter-fields">
                    <button class="toolbar-control" type="button" disabled={!page.offset}
                      onclick={() => showPaths(group, page.offset - pathPageSize)}>Previous paths</button>
                    <button class="toolbar-control" type="button" disabled={page.offset + page.paths.length >= group.paths}
                      onclick={() => showPaths(group, page.offset + page.paths.length)}>Next paths</button>
                  </div>
                {/if}
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  </div>
  <div class="filter-footer">
    <span role="status">
      {error || result?.error ||
        (searching ? (stopping ? 'Cancelling…' : `Searching for duplicates… · ${resultScope}`) :
          result?.phase === 'cancelled' ? 'Search cancelled' :
          result?.phase === 'completed' ?
            (result.total ? `${numberLabel(result.total)} duplicate groups` : 'No duplicates found') +
              (result.skipped ? ` · ${numberLabel(result.skipped)} files skipped` : '') +
              ` · ${resultScope}` : '')}
    </span>
    {#if result && (offset > 0 || offset + result.groups.length < result.total)}
      <div class="filter-fields">
        <button class="toolbar-control" type="button" disabled={paging || offset === 0}
          onclick={() => showPage(offset - groupPageSize)}>Previous groups</button>
        <button class="toolbar-control" type="button" disabled={paging || offset + result.groups.length >= result.total}
          onclick={() => result && showPage(offset + result.groups.length)}>Next groups</button>
      </div>
    {/if}
  </div>
</section>
