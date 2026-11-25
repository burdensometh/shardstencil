use crate::model::{Code, Fault, Result, Scope};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
struct Node {
    parent: Option<u32>,
    depth: u16,
    position: usize,
}

#[derive(Default, Debug)]
pub struct Hierarchy {
    nodes: BTreeMap<u32, Node>,
    children: BTreeMap<u32, Vec<u32>>,
}

impl Hierarchy {
    pub(super) fn depth_for(&self, id: u32, parent: Option<u32>, max_depth: u16) -> Result<u16> {
        if id == 0 || self.nodes.contains_key(&id) {
            return Err(Fault::new(Code::Hierarchy, "invalid or duplicate group id").in_group(id));
        }
        let depth = match parent {
            None => 0,
            Some(parent) => self
                .nodes
                .get(&parent)
                .ok_or_else(|| {
                    Fault::new(
                        Code::Hierarchy,
                        format!("parent {parent} must occur before its child"),
                    )
                    .in_group(id)
                })?
                .depth
                .checked_add(1)
                .ok_or_else(|| {
                    Fault::new(Code::Budget, "group depth cannot be represented").in_group(id)
                })?,
        };
        if depth > max_depth {
            return Err(Fault::new(Code::Budget, "group nesting exceeds limit").in_group(id));
        }
        Ok(depth)
    }

    pub fn insert(&mut self, id: u32, parent: Option<u32>, max_depth: u16) -> Result<()> {
        let depth = self.depth_for(id, parent, max_depth)?;
        self.nodes.insert(
            id,
            Node {
                parent,
                depth,
                position: self.nodes.len(),
            },
        );
        if let Some(parent) = parent {
            self.children.entry(parent).or_default().push(id);
        }
        Ok(())
    }

    pub fn position(&self, id: u32) -> Option<usize> {
        self.nodes.get(&id).map(|node| node.position)
    }

    pub fn path(&self, id: u32) -> Option<Vec<u32>> {
        let mut positions = Vec::new();
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            let node = self.nodes.get(&current)?;
            positions.push(current);
            cursor = node.parent;
        }
        positions.reverse();
        Some(positions)
    }

    pub fn ordered_positions(&self, scope: Scope, len: usize) -> Result<Vec<usize>> {
        let missing = |id| Fault::new(Code::Selection, "requested group is absent").in_group(id);
        match scope {
            Scope::All => Ok((0..len).collect()),
            Scope::Group(id) => Ok(vec![self.position(id).ok_or_else(|| missing(id))?]),
            Scope::Subtree(root) => {
                let mut found = BTreeSet::new();
                let mut stack = vec![root];
                while let Some(id) = stack.pop() {
                    found.insert(self.position(id).ok_or_else(|| missing(id))?);
                    if let Some(children) = self.children.get(&id) {
                        stack.extend(children);
                    }
                }
                Ok(found.into_iter().collect())
            }
        }
    }
}
