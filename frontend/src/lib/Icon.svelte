<script lang="ts">
  let { name, size = 18 }: { name: string; size?: number } = $props();
  const paths: Record<string, string[]> = {
    game: [
      'M7 6h10c3 0 5 10 4 12-1 2-4-1-6-3H9c-2 2-5 5-6 3-1-2 1-12 4-12 M7 9v5 M4.5 11.5h5 M16 10h.01 M19 13h.01',
    ],
    grid: ['M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z'],
    archive: ['M3 4h18v5H3z M5 9v11h14V9 M10 13h4'],
    document: ['M14 2H5v20h14V7z M14 2v5h5 M8 12h8 M8 16h6'],
    file: ['M14 2H5v20h14V7z M14 2v5h5'],
    image: ['M3 3h18v18H3z M3 16l5-5 5 5 4-4 4 4 M7 7h.01'],
    video: ['M3 5h13v14H3z M16 9l5-3v12l-5-3z'],
    audio: [
      'M9 18V5l12-2v13 M9 5l12-2v5L9 10 M9 18a3 3 0 1 1-3-3c1.7 0 3 1.3 3 3 M21 16a3 3 0 1 1-3-3c1.7 0 3 1.3 3 3',
    ],
    box: ['M12 2l9 5v10l-9 5-9-5V7z M3 7l9 5 9-5 M12 12v10 M7.5 4.5l9 5'],
    code: ['M8 6l-6 6 6 6 M16 6l6 6-6 6 M14 3l-4 18'],
    shield: ['M12 2l9 4v6c0 5-9 10-9 10S3 17 3 12V6z M8 12l3 3 5-6'],
    scan: ['M8 3H3v5 M16 3h5v5 M21 16v5h-5 M8 21H3v-5 M7 12h10'],
    refresh: ['M20 7v5h-5 M4 17v-5h5 M5 7a8 8 0 0 1 13-2l2 3 M4 16l2 3a8 8 0 0 0 13-2'],
    arrow: ['M5 12h14 M13 6l6 6-6 6'],
    left: ['M15 5l-7 7 7 7'],
    right: ['M9 5l7 7-7 7'],
    down: ['M6 9l6 6 6-6'],
    close: ['M6 6l12 12 M18 6L6 18'],
    stop: ['M6 6h12v12H6z'],
    drive: ['M5 4h14l3 15H2z M3 14h18 M16 17h.01 M19 17h.01'],
    folder: ['M3 6h7l2 3h9v12H3z M3 6V3h7l2 3h9v3'],
    info: ['M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20 M12 11v6 M12 7h.01'],
    check: ['M5 12l4 4L19 6'],
    undo: ['M3 9h11a6 6 0 0 1 0 12 M3 9l5-5 M3 9l5 5'],
  };
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width="1.6"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
>
  {#each paths[name] || paths.file as d}<path {d} />{/each}
</svg>
