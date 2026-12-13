import { sortChildren } from './file-tree';
import type { ReadChildren, TreeNode, TreeSource } from './file-tree';

type Fixture = {
  name: string;
  bytes?: number;
  allocated?: number;
  children?: readonly Fixture[];
};

const MiB = 1024 ** 2;
const GiB = 1024 ** 3;
const file = (name: string, bytes: number, allocated?: number): Fixture => ({
  name,
  bytes,
  allocated,
});
const folder = (name: string, ...children: Fixture[]): Fixture => ({ name, children });

const fixtures = [
  {
    id: 'projects',
    root: folder(
      'D:\\Projects',
      folder(
        'Media workspace',
        folder(
          'Studio',
          folder(
            '2026',
            folder(
              'Release 07',
              folder(
                'Camera originals',
                folder(
                  'Session 12',
                  folder(
                    'ProRes masters',
                    file(
                      'Session 12 – Interview camera originals – final assembly master.mov',
                      8 * GiB,
                    ),
                    file('Interview backup.mov', 3 * GiB),
                  ),
                ),
              ),
            ),
          ),
        ),
        file('Proxy footage.mp4', 980 * MiB),
      ),
      folder(
        'Disk images',
        file('development.vhdx', 27 * GiB, 9 * GiB),
        file('rescue.iso', 2 * GiB),
      ),
      folder('Archives', file('Project 2.zip', 814 * MiB), file('Project 12.zip', 3 * GiB)),
      folder('Empty workspace', folder('No exports'), file('placeholder.txt', 0)),
      ...Array.from({ length: 64 }, (_, index) =>
        folder(
          `Workspace ${String(index + 1).padStart(2, '0')}`,
          file('assets.bin', (index + 2) * 11 * MiB + 131),
          file('README.md', 1200 + index),
        ),
      ),
    ),
  },
  {
    id: 'downloads',
    root: folder(
      'C:\\Users\\Demo\\Downloads',
      folder('Packages', file('diagnostics.zip', 488 * MiB), file('SDK installer.exe', 629 * MiB)),
      folder('Invoices', file('October.pdf', 710_445), file('November.pdf', 687_650)),
      file('Windows evaluation.iso', 5 * GiB),
      file('release-notes.txt', 7344),
    ),
  },
];

function materialize(fixture: Fixture, id: string, order: number): TreeNode {
  const children = (fixture.children ?? []).map((child, index) =>
    materialize(child, `${id}/${index}`, order + index + 1),
  );
  const isDirectory = fixture.children !== undefined;
  const modified = Date.UTC(2026, 8, 1 + (order % 60));
  const bytes = fixture.bytes ?? 0;

  return {
    id,
    name: fixture.name,
    kind: isDirectory ? 'directory' : 'file',
    size: isDirectory ? children.reduce((sum, child) => sum + (child.size ?? 0), 0) : bytes,
    allocated: isDirectory
      ? children.reduce((sum, child) => sum + (child.allocated ?? 0), 0)
      : (fixture.allocated ?? Math.ceil(bytes / 4096) * 4096),
    files: isDirectory ? children.reduce((sum, child) => sum + child.files, 0) : 1,
    folders: children.reduce(
      (sum, child) => sum + child.folders + Number(child.kind === 'directory'),
      0,
    ),
    modified: children.length
      ? Math.max(...children.map((child) => child.modified ?? 0))
      : modified,
    childCount: children.length,
    children,
  };
}

export const mockTree: TreeSource = {
  roots: fixtures.map(({ id, root }) => ({ id, label: root.name })),
  async load(id) {
    const fixture = fixtures.find((item) => item.id === id);
    if (!fixture) throw new Error('Sample directory unavailable.');
    return materialize(fixture.root, id, 0);
  },
};

export function mockPageReader(root: TreeNode): ReadChildren {
  const nodes = new Map<string, TreeNode>();
  const pending = [root];
  while (pending.length) {
    const node = pending.pop()!;
    nodes.set(node.id, node);
    pending.push(...node.children);
  }
  return async (parentId, offset, limit, sort, descending) => {
    const children = nodes.get(parentId)?.children ?? [];
    return {
      revision: 0,
      total: children.length,
      items: sortChildren(children, sort, descending).slice(offset, offset + limit),
    };
  };
}
