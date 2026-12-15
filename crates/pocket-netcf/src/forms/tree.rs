//! Guest nodes have object identity even when detached from a view.
use super::{BTreeMap, Forms, Machine, Value};
use crate::vm::Fault;
use pocket_kernel::{
    framebuffer::pack_rgb565,
    gdi::{Font, Surface},
    text, Framebuffer,
};

const ROW: i32 = 18;
const MAX_NODES: usize = 4096;

#[derive(Default, Clone)]
struct Node {
    text: String,
    width: i32,
    parent: Option<usize>,
    children: Vec<usize>,
    expanded: bool,
}
#[derive(Default, Clone)]
struct View {
    selected: Option<usize>,
    first: usize,
    offset: i32,
}

#[derive(Default, Clone)]
pub(super) struct Trees {
    nodes: BTreeMap<usize, Node>,
    views: BTreeMap<usize, View>,
}
impl Trees {
    pub(super) fn view(&mut self, id: usize) -> Option<()> {
        if self.nodes.len() >= MAX_NODES || self.nodes.contains_key(&id) {
            return None;
        }
        self.views.insert(id, View::default());
        self.nodes.insert(id, Node::default());
        Some(())
    }
    pub(super) fn trace(&self, id: usize, roots: &mut Vec<Value>) {
        if let Some(node) = self.nodes.get(&id) {
            roots.extend(
                node.children
                    .iter()
                    .copied()
                    .chain(node.parent)
                    .map(Value::Reference),
            );
        }
    }
    pub(super) fn sweep(&mut self, live: &[bool]) {
        self.nodes.retain(|&id, _| live[id]);
        self.views.retain(|&id, _| live[id]);
    }
    fn create(&mut self, id: usize, text: String) -> Result<(), Fault> {
        if self.nodes.len() >= MAX_NODES || text.len() > 1024 {
            return Err(Fault::Budget);
        }
        if self.nodes.contains_key(&id) {
            return Err(Fault::Reference);
        }
        let width = label(&text).width;
        self.nodes.insert(
            id,
            Node {
                text,
                width,
                ..Node::default()
            },
        );
        Ok(())
    }
    fn attach(&mut self, parent: usize, child: usize) -> Result<Value, Fault> {
        if self.views.contains_key(&child)
            || self
                .nodes
                .get(&child)
                .ok_or(Fault::Reference)?
                .parent
                .is_some()
        {
            return Err(Fault::Reference);
        }
        let mut cursor = Some(parent);
        while let Some(id) = cursor {
            if id == child {
                return Err(Fault::Reference);
            }
            cursor = self.nodes.get(&id).ok_or(Fault::Reference)?.parent;
        }
        self.nodes
            .get_mut(&parent)
            .ok_or(Fault::Reference)?
            .children
            .try_reserve(1)
            .map_err(|_| Fault::Budget)?;
        self.nodes.get_mut(&child).ok_or(Fault::Reference)?.parent = Some(parent);
        let children = &mut self
            .nodes
            .get_mut(&parent)
            .ok_or(Fault::Reference)?
            .children;
        children.push(child);
        Ok(Value::Int(children.len() as i32 - 1))
    }
    fn clear(&mut self, parent: usize) -> Result<(), Fault> {
        let node = self.nodes.get_mut(&parent).ok_or(Fault::Reference)?;
        node.expanded = false;
        for id in std::mem::take(&mut node.children) {
            self.nodes.get_mut(&id).ok_or(Fault::Reference)?.parent = None;
        }
        if let Some(view) = self.views.get_mut(&parent) {
            *view = View::default();
        }
        for (root, view) in &mut self.views {
            if let Some(mut id) = view.selected {
                while let Some(up) = self.nodes[&id].parent {
                    id = up;
                }
                if *root != id {
                    view.selected = None;
                }
            }
        }
        Ok(())
    }
}

impl Forms {
    pub fn has_trees(&self) -> bool {
        !self.trees.nodes.is_empty()
    }
    pub fn tree_call(
        &mut self,
        machine: &mut Machine,
        class: &str,
        name: &str,
        args: &[Value],
        text: Option<String>,
    ) -> Result<Option<Value>, Fault> {
        use Value::{Reference as Ref, TreeNodes};
        let trees = &mut self.trees;
        let result = match (class, name, args) {
            ("TreeNode", ".ctor", [Ref(id), _]) => {
                trees.create(*id, text.ok_or(Fault::InvalidSignature)?)?;
                None
            }
            ("TreeNode" | "TreeView", "get_Nodes", [Ref(id)])
                if trees.nodes.contains_key(id)
                    && trees.views.contains_key(id) == (class == "TreeView") =>
            {
                Some(TreeNodes(*id))
            }
            ("TreeNodeCollection", "Clear", [TreeNodes(parent)]) => {
                trees.clear(*parent)?;
                None
            }
            ("TreeNodeCollection", "Add", [TreeNodes(parent), Ref(id)]) => {
                Some(trees.attach(*parent, *id)?)
            }
            ("TreeNodeCollection", "Add", [TreeNodes(parent), _]) => {
                let id = machine.service_identity()?;
                trees.create(id, text.ok_or(Fault::InvalidSignature)?)?;
                trees.attach(*parent, id)?;
                Some(Ref(id))
            }
            ("TreeViewEventArgs", "get_Node", [Value::TreeSelection(id)]) => Some(Ref(*id)),
            ("TreeNode", "get_Parent" | "get_Index", [Ref(id)]) => {
                let parent = trees.nodes.get(id).ok_or(Fault::Reference)?.parent;
                if name == "get_Parent" {
                    Some(
                        parent
                            .filter(|p| !trees.views.contains_key(p))
                            .map_or(Value::Null, Ref),
                    )
                } else {
                    Some(Value::Int(
                        parent
                            .and_then(|p| trees.nodes[&p].children.iter().position(|v| v == id))
                            .map_or(0, |i| i as i32),
                    ))
                }
            }
            _ => return Err(Fault::InvalidSignature),
        };
        Ok(result)
    }
}

fn label(s: &str) -> text::Layout {
    text::layout(Some(&Font::new(13)), &s.encode_utf16().collect::<Vec<_>>())
}

struct Rows {
    items: Vec<(usize, i32)>,
    count: usize,
    max_offset: i32,
    bar: bool,
}
impl Rows {
    fn clamp(&self, v: &mut View) {
        v.first = v.first.min(self.items.len().saturating_sub(self.count));
        v.offset = v.offset.min(self.max_offset);
    }
}

impl Trees {
    fn rows(&self, root: usize, (w, h): (i32, i32)) -> Rows {
        let mut items = Vec::new();
        let mut pending = vec![(root, -ROW)];
        let mut width = 0;
        while let Some((id, x)) = pending.pop() {
            let node = &self.nodes[&id];
            if id != root {
                items.push((id, x));
                width = width.max(x + ROW + node.width + 3);
            }
            if id == root || node.expanded {
                pending.extend(node.children.iter().rev().map(|&child| (child, x + ROW)));
            }
        }
        let bar = h >= 2 * ROW && (items.len() as i32 * ROW > h || width > w);
        let count = ((h - if bar { ROW } else { 0 }) / ROW).max(0) as usize;
        Rows {
            items,
            count,
            max_offset: (width - w).max(0),
            bar,
        }
    }
    pub(super) fn click(&mut self, id: usize, size: (i32, i32), mouse: Value) -> Option<usize> {
        let Value::MouseEvent(x, y) = mouse else {
            return None;
        };
        let (w, h) = size;
        let rows = self.rows(id, size);
        let view = self.views.get_mut(&id)?;
        rows.clamp(view);
        if rows.bar && y >= h - ROW {
            match x * 4 / w {
                0 => view.offset = (view.offset - 48).max(0),
                1 => view.offset += 48,
                2 => view.first = view.first.saturating_sub(1),
                _ => view.first += 1,
            }
            rows.clamp(view);
            return None;
        }
        let row = (y / ROW) as usize;
        if row >= rows.count {
            return None;
        }
        let &(key, left) = rows.items.get(view.first + row)?;
        let node = self.nodes.get_mut(&key)?;
        if (left..left + ROW).contains(&(x + view.offset)) && !node.children.is_empty() {
            node.expanded = !node.expanded;
        } else if view.selected != Some(key) {
            view.selected = Some(key);
            return Some(key);
        }
        None
    }
    pub(super) fn paint(&self, id: usize, frame: &mut Framebuffer, clip: [i32; 4]) {
        let [x, y, right, bottom] = clip;
        let (w, h) = (right - x, bottom - y);
        frame.fill_rect(x, y, w, h, 0xffff);
        let rows = self.rows(id, (w, h));
        let mut view = self.views[&id].clone();
        rows.clamp(&mut view);
        let blue = pack_rgb565(19, 81, 148);
        for (i, &(key, indent)) in rows
            .items
            .iter()
            .skip(view.first)
            .take(rows.count)
            .enumerate()
        {
            let node = &self.nodes[&key];
            let top = y + i as i32 * ROW;
            let left = x + indent - view.offset;
            let selected = view.selected == Some(key);
            if selected {
                frame.fill_rect(x, top, w, ROW, blue);
            }
            let ink = if selected { 0xffff } else { 0 };
            if !node.children.is_empty() && left >= x && left + ROW <= right {
                frame.stroke_rect(left + 4, top + 4, 11, 11, ink);
                frame.fill_rect(left + 6, top + 9, 7, 1, ink);
                if !node.expanded {
                    frame.fill_rect(left + 9, top + 6, 1, 7, ink);
                }
            }
            label(&node.text).draw(&mut Surface::Screen(frame), left + ROW, top + 2, ink, clip);
        }
        if rows.bar {
            frame.fill_rect(x, bottom - ROW, w, ROW, pack_rgb565(228, 235, 243));
            let enabled = [
                view.offset > 0,
                view.offset < rows.max_offset,
                view.first > 0,
                view.first + rows.count < rows.items.len(),
            ];
            for (i, on) in enabled.into_iter().enumerate() {
                let cx = x + (2 * i as i32 + 1) * w / 8;
                let cy = bottom - ROW / 2;
                let ink = if on { blue } else { pack_rgb565(169, 182, 193) };
                if w < 40 {
                    continue;
                }
                for j in 0..5 {
                    let d = if i % 2 == 0 { j - 2 } else { 2 - j };
                    if i < 2 {
                        frame.fill_rect(cx + d, cy - j, 1, j * 2 + 1, ink);
                    } else {
                        frame.fill_rect(cx - j, cy + d, j * 2 + 1, 1, ink);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl Forms {
    pub fn tree_labels(&self, x: i32, y: i32) -> Vec<&str> {
        let (id, _) = self.hit_test(x, y).unwrap();
        self.trees
            .rows(id, self.controls[&id].size)
            .items
            .into_iter()
            .map(|(key, _)| self.trees.nodes[&key].text.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detached_subtrees_retain_children_and_reject_cycles() {
        let mut trees = Trees::default();
        trees.view(0).unwrap();
        trees.create(1, "a".into()).unwrap();
        trees.create(2, "b".into()).unwrap();
        trees.attach(0, 1).unwrap();
        trees.attach(1, 2).unwrap();
        assert!(trees.attach(0, 2).is_err());
        trees.clear(0).unwrap();
        assert!(trees.attach(2, 1).is_err());
        assert!(trees.attach(2, 0).is_err());
        assert_eq!(trees.nodes[&2].parent, Some(1));
        assert_eq!(trees.attach(0, 1), Ok(Value::Int(0)));
        assert_eq!(trees.create(3, "a".repeat(1025)), Err(Fault::Budget));
    }
}
