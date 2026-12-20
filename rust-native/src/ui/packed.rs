use crate::scan::{Node, Tree};
use std::collections::TryReserveError;

pub(super) struct PackedTree(Vec<u8>);

fn put(out: &mut Vec<u8>, mut number: u64) {
    while number >= 128 {
        out.push(number as u8 | 128);
        number >>= 7;
    }
    out.push(number as u8);
}

fn get(input: &mut impl Iterator<Item = u8>) -> u64 {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let next = input.next().expect("internally packed tree");
        value |= u64::from(next & 127) << shift;
        if next < 128 {
            return value;
        }
    }
    unreachable!("invalid packed integer");
}

impl PackedTree {
    pub(super) fn pack(tree: &Tree) -> Result<Self, TryReserveError> {
        let mut out = Vec::new();
        out.try_reserve(tree.nodes.len().saturating_mul(48).max(40))?;
        for value in [
            tree.serial,
            tree.errors as u64,
            tree.skipped as u64,
            tree.nodes.len() as u64,
        ] {
            put(&mut out, value);
        }
        for node in &tree.nodes {
            // A varint uses at most ten bytes, and a UTF-16 code unit at most three.
            out.try_reserve(
                110_usize
                    .saturating_add(node.name.len().saturating_mul(3))
                    .saturating_add(node.children.len().saturating_mul(10)),
            )?;
            let flags = [
                node.directory,
                node.partial,
                node.allocated_partial,
                node.hardlink_alias,
                node.link,
                node.skipped,
                node.wof,
                node.logical.is_some(),
                node.allocated.is_some(),
                node.modified().is_some(),
            ]
            .into_iter()
            .enumerate()
            .fold(0, |flags, (bit, set)| flags | (u64::from(set) << bit));
            for value in [
                flags,
                node.reference & ((1 << 48) - 1),
                node.reference >> 48,
                node.parent().map_or(0, |parent| parent as u64 + 1),
                node.name.len() as u64,
            ] {
                put(&mut out, value);
            }
            for &ch in &node.name {
                put(&mut out, u64::from(ch));
            }
            if let Some(size) = node.logical {
                put(&mut out, size);
            }
            if let Some(size) = node.allocated {
                put(&mut out, size);
            }
            if let Some(time) = node.modified() {
                put(&mut out, ((time << 1) ^ (time >> 63)) as u64);
            }
            put(&mut out, node.files);
            put(&mut out, node.folders);
            put(&mut out, node.children.len() as u64);
            for &child in &node.children {
                put(&mut out, child as u64);
            }
        }
        Ok(Self(out))
    }

    pub(super) fn bytes(&self) -> usize {
        self.0.len()
    }

    pub(super) fn unpack(self) -> Tree {
        let mut input = self.0.into_iter();
        let serial = get(&mut input);
        let errors = get(&mut input) as usize;
        let skipped = get(&mut input) as usize;
        let count = get(&mut input) as usize;
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            let flags = get(&mut input);
            let set = |bit: u32| flags & (1 << bit) != 0;
            let reference = get(&mut input) | get(&mut input) << 48;
            let parent = (get(&mut input) as usize).checked_sub(1);
            let name = (0..get(&mut input))
                .map(|_| get(&mut input) as u16)
                .collect();
            let logical = set(7).then(|| get(&mut input));
            let allocated = set(8).then(|| get(&mut input));
            let modified = set(9).then(|| {
                let v = get(&mut input);
                (v >> 1) as i64 ^ -((v & 1) as i64)
            });
            let mut node = Node::new(name, parent, set(0), logical, allocated);
            node.partial = set(1);
            node.allocated_partial = set(2);
            node.hardlink_alias = set(3);
            node.link = set(4);
            node.skipped = set(5);
            node.wof = set(6);
            node.reference = reference;
            node.set_modified(modified);
            node.files = get(&mut input);
            node.folders = get(&mut input);
            node.children = (0..get(&mut input))
                .map(|_| get(&mut input) as usize)
                .collect();
            nodes.push(node);
        }
        assert!(input.next().is_none());
        Tree {
            nodes,
            serial,
            errors,
            skipped,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_preserves_tree_fields_and_utf16() {
        let mut root = Node::new(vec![b'X'.into(), 0xd800], None, true, Some(u64::MAX), None);
        root.children.push(1);
        root.reference = u64::MAX;
        root.files = 31;
        root.folders = 7;
        root.partial = true;
        root.allocated_partial = false;
        root.set_modified(Some(i64::MIN));
        let mut child = Node::new(vec![0xdfff, 0x401], Some(0), false, None, Some(0));
        child.hardlink_alias = true;
        child.link = true;
        child.skipped = true;
        child.wof = true;
        child.set_modified(Some(1_766_000_000_000));
        let tree = Tree {
            nodes: vec![root, child],
            serial: 17,
            errors: 18,
            skipped: 19,
        };
        assert_eq!(
            format!("{tree:?}"),
            format!("{:?}", PackedTree::pack(&tree).unwrap().unpack())
        );
    }
}
