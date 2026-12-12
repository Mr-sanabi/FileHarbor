<script lang="ts">
  import { onMount } from 'svelte';
  import FileTree from './lib/FileTree.svelte';
  import { numberLabel, sizeLabel } from './lib/file-tree';
  import type { TreeNode } from './lib/file-tree';
  import { mockTree } from './lib/mock-tree';

  let directory = $state(mockTree.roots[0].id);
  let root = $state.raw<TreeNode | null>(null);
  let selectedName = $state('');
  let loading = $state(false);
  let message = $state('');

  async function load(id: string) {
    loading = true;
    message = '';
    try {
      root = await mockTree.load(id);
      if (id !== directory) selectedName = '';
      directory = id;
    } catch (error) {
      message = error instanceof Error ? error.message : 'Unable to load the sample directory.';
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    void load(directory);
  });
</script>

<div class="workspace">
  <header class="toolbar" aria-label="Directory tools">
    <select
      class="toolbar-control directory-select"
      aria-label="Select Directory"
      disabled={loading}
      onchange={(event) => {
        const id = event.currentTarget.value;
        event.currentTarget.value = '';
        if (id) void load(id);
      }}
    >
      <option value="" selected disabled>Select Directory</option>
      {#each mockTree.roots as item (item.id)}
        <option value={item.id}>{item.label}</option>
      {/each}
    </select>
    <button
      class="toolbar-control"
      type="button"
      disabled={loading}
      onclick={() => load(directory)}
    >
      Refresh
    </button>
  </header>

  <main class="tree-pane" aria-label="File system">
    {#if root}
      {#key directory}
        <FileTree {root} onselection={(name) => (selectedName = name)} />
      {/key}
    {/if}
  </main>

  <footer class="status-bar">
    <span role="status">
      {message || (loading ? 'Loading sample directory…' : (root?.name ?? ''))}
    </span>
    {#if root}
      <span>{numberLabel(root.files)} files</span>
      <span>{numberLabel(root.folders)} folders</span>
      <span>{sizeLabel(root.size)} total</span>
    {/if}
    {#if selectedName}<span class="status-selection" title={selectedName}>{selectedName}</span>{/if}
    <span class="status-source">Sample data</span>
  </footer>
</div>
