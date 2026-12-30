use std::any::Any;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use std::marker::PhantomData;

use crate::element::{Color, Element, Font, TextSize};
use crate::params::{Param, Params};

/// An element in a `Tree`. Ids aren't reused, so one never names a later element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(u32);

/// A UI tree, and the signals and effects that change it.
pub struct Tree {
    nodes: Vec<Option<Node>>,
    changes: Changes,
    signals: Vec<Box<dyn Any + Send + Sync>>,
    /// The effects that read each signal.
    readers: Vec<Vec<usize>>,
    /// `None` while the effect runs, and once its owner is removed.
    effects: Vec<Option<Effect>>,
    /// The element each effect goes with, if any.
    owners: Vec<Option<Id>>,
    pub(crate) params: Params,
}

type Effect = Box<dyn FnMut(&mut Tree) + Send + Sync>;

struct Node {
    element: Element,
    parent: Option<Id>,
    children: Vec<Id>,
}

/// What changed since the last `take_changes`, for drawing only that.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// New elements, and elements whose fields, or inherited text properties, changed.
    pub updated: BTreeSet<Id>,
    /// Removed elements, descendants included.
    pub removed: Vec<Id>,
    /// Elements whose children were added to or removed.
    pub reordered: BTreeSet<Id>,
}

/// A value effects can read and re-run on. A handle: copy it freely.
pub struct Signal<T> {
    index: usize,
    value: PhantomData<fn() -> T>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Signal<T> {}

impl<T> Signal<T> {
    pub fn id(self) -> SignalId {
        SignalId(self.index)
    }
}

/// A signal of any type, for listing what an effect reads.
#[derive(Clone, Copy, Debug)]
pub struct SignalId(usize);

impl Tree {
    pub fn new(root: Element) -> Tree {
        let mut tree = Tree {
            nodes: Vec::new(),
            changes: Changes::default(),
            signals: Vec::new(),
            readers: Vec::new(),
            effects: Vec::new(),
            owners: Vec::new(),
            params: Params::default(),
        };
        tree.insert(root, None);
        tree
    }

    pub fn root(&self) -> Id {
        Id(0)
    }

    pub fn append(&mut self, parent: Id, element: Element) -> Id {
        let id = self.insert(element, Some(parent));
        self.node_mut(parent).children.push(id);
        self.changes.reordered.insert(parent);
        id
    }

    fn insert(&mut self, element: Element, parent: Option<Id>) -> Id {
        let id = Id(self.nodes.len() as u32);
        self.nodes.push(Some(Node {
            element,
            parent,
            children: Vec::new(),
        }));
        self.changes.updated.insert(id);
        id
    }

    /// Removes the element and its descendants, with the effects they own. The root stays.
    pub fn remove(&mut self, id: Id) {
        let Some(parent) = self.node(id).parent else {
            return;
        };
        self.node_mut(parent).children.retain(|&c| c != id);
        self.changes.reordered.insert(parent);
        let removed = self.descendants(id);
        for &gone in &removed {
            self.nodes[gone.0 as usize] = None;
            self.changes.updated.remove(&gone);
            self.changes.reordered.remove(&gone);
            self.changes.removed.push(gone);
        }
        (self.params.fills).retain(|fill| !removed.contains(&fill.element));
        let freed: HashSet<usize> = (0..self.owners.len())
            .filter(|&i| self.owners[i].is_some_and(|o| removed.contains(&o)))
            .collect();
        for &i in &freed {
            self.effects[i] = None;
        }
        for readers in &mut self.readers {
            readers.retain(|i| !freed.contains(i));
        }
    }

    /// Puts `parent`'s children in this order. It must hold exactly the same children.
    fn reorder(&mut self, parent: Id, children: Vec<Id>) {
        if self.node(parent).children != children {
            self.node_mut(parent).children = children;
            self.changes.reordered.insert(parent);
        }
    }

    /// The element whose `id` field is `id`.
    pub fn find(&self, id: &str) -> Option<Id> {
        (0..self.nodes.len() as u32)
            .map(Id)
            .find(|&at| self.contains(at) && self.element(at).id == id)
    }

    pub fn contains(&self, id: Id) -> bool {
        self.nodes.get(id.0 as usize).is_some_and(Option::is_some)
    }

    pub fn element(&self, id: Id) -> &Element {
        &self.node(id).element
    }

    pub fn parent(&self, id: Id) -> Option<Id> {
        self.node(id).parent
    }

    pub fn children(&self, id: Id) -> &[Id] {
        &self.node(id).children
    }

    pub fn update(&mut self, id: Id, change: impl FnOnce(&mut Element)) {
        let inherited = |e: &Element| (e.color, e.own_font_size(), e.own_font(), e.bold);
        let element = &mut self.node_mut(id).element;
        let before = inherited(element);
        change(element);
        if before == inherited(element) {
            self.changes.updated.insert(id);
        } else {
            let all = self.descendants(id);
            self.changes.updated.extend(all);
        }
    }

    /// Sets a parameter of the component `id` is the outermost element of, which changes only the
    /// element fields it fills.
    pub fn set_param(&mut self, id: Id, name: &str, value: impl Into<Param>) {
        let component = self.params.outermost[&id];
        let param = self.params.uses[component].get_mut(name);
        // The value names no parameters, so which use it's from doesn't matter.
        *param.expect("the component has the parameter") = (value.into().0, component);
        let changed: Vec<_> = (self.params.fills.iter())
            .filter(|fill| (self.params).depends(&fill.value, fill.user, (component, name)))
            .map(|fill| {
                let value = self.params.resolve(&fill.value, fill.user);
                (fill.element, fill.field.clone(), value)
            })
            .collect();
        for (element, field, value) in changed {
            self.update(element, |element| {
                (element.set(&field, value)).expect("the value has the parameter's type")
            });
        }
    }

    /// The element's text color: its own, else its nearest ancestor's.
    pub fn color(&self, id: Id) -> Color {
        self.inherited(id, |e| e.color).unwrap_or(Color::Foreground)
    }

    pub fn font_size(&self, id: Id) -> TextSize {
        self.inherited(id, Element::own_font_size)
            .unwrap_or(TextSize::M)
    }

    pub fn font(&self, id: Id) -> Font {
        self.inherited(id, Element::own_font).unwrap_or(Font::Text)
    }

    pub fn bold(&self, id: Id) -> bool {
        self.inherited(id, |e| e.bold).unwrap_or(false)
    }

    fn inherited<T>(&self, id: Id, field: impl Fn(&Element) -> Option<T>) -> Option<T> {
        let mut at = Some(id);
        while let Some(id) = at {
            if let Some(value) = field(self.element(id)) {
                return Some(value);
            }
            at = self.parent(id);
        }
        None
    }

    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    pub fn signal<T: Send + Sync + 'static>(&mut self, value: T) -> Signal<T> {
        self.signals.push(Box::new(value));
        self.readers.push(Vec::new());
        Signal {
            index: self.signals.len() - 1,
            value: PhantomData,
        }
    }

    pub fn get<T: 'static>(&self, signal: Signal<T>) -> &T {
        self.signals[signal.index]
            .downcast_ref()
            .expect("a signal's handle has its value's type")
    }

    /// Sets the value and re-runs the effects that read the signal.
    pub fn set<T: Send + Sync + 'static>(&mut self, signal: Signal<T>, value: T) {
        self.signals[signal.index] = Box::new(value);
        // A copy, since an effect that runs can add effects reading this signal.
        for effect in self.readers[signal.index].clone() {
            self.run(effect);
        }
    }

    /// Runs `effect` now, and again whenever a signal in `reads` is set.
    pub fn effect(
        &mut self,
        reads: &[SignalId],
        effect: impl FnMut(&mut Tree) + Send + Sync + 'static,
    ) {
        self.add_effect(None, reads, Box::new(effect));
    }

    /// An effect that stops when `owner` is removed.
    fn add_effect(&mut self, owner: Option<Id>, reads: &[SignalId], effect: Effect) {
        let index = self.effects.len();
        self.effects.push(Some(effect));
        self.owners.push(owner);
        for read in reads {
            self.readers[read.0].push(index);
        }
        self.run(index);
    }

    /// Keeps one field of an element set from a signal, until the element is removed.
    pub fn bind<T: Clone + Send + Sync + 'static>(
        &mut self,
        id: Id,
        signal: Signal<T>,
        set: fn(&mut Element, T),
    ) {
        let effect = move |tree: &mut Tree| {
            if tree.contains(id) {
                let value = tree.get(signal).clone();
                tree.update(id, |element| set(element, value));
            }
        };
        self.add_effect(Some(id), &[signal.id()], Box::new(effect));
    }

    /// Keeps a component's parameter set from a signal, as `set_param` sets it, until the
    /// component is removed.
    pub fn bind_param<T>(&mut self, id: Id, name: &'static str, signal: Signal<T>)
    where
        T: Clone + Into<Param> + Send + Sync + 'static,
    {
        let effect = move |tree: &mut Tree| {
            let value = tree.get(signal).clone();
            tree.set_param(id, name, value);
        };
        self.add_effect(Some(id), &[signal.id()], Box::new(effect));
    }

    /// Keeps one child of `parent` per item, matched by `key`, building a new item's child with
    /// `build`, which appends it and returns its id. Items with a key seen earlier in the list are
    /// skipped. The list owns all of `parent`'s children. A kept item's child stays as it was
    /// built, with its focus and scroll.
    pub fn list<T, K>(
        &mut self,
        parent: Id,
        items: Signal<Vec<T>>,
        key: impl Fn(&T) -> K + Send + Sync + 'static,
        mut build: impl FnMut(&mut Tree, Id, &T) -> Id + Send + Sync + 'static,
    ) where
        T: Send + Sync + 'static,
        K: Eq + Hash + Send + Sync + 'static,
    {
        let mut shown: HashMap<K, Id> = HashMap::new();
        let effect = move |tree: &mut Tree| {
            // Out of the signal while `build` changes the tree, and back after.
            let list = std::mem::take(tree.signal_mut(items));
            let mut kept = HashMap::new();
            let mut order = Vec::new();
            for item in &list {
                let k = key(item);
                if kept.contains_key(&k) {
                    continue;
                }
                let id = match shown.remove(&k) {
                    Some(id) => id,
                    None => build(tree, parent, item),
                };
                order.push(id);
                kept.insert(k, id);
            }
            for (_, gone) in shown.drain() {
                tree.remove(gone);
            }
            tree.reorder(parent, order);
            shown = kept;
            *tree.signal_mut(items) = list;
        };
        self.add_effect(Some(parent), &[items.id()], Box::new(effect));
    }

    fn signal_mut<T: 'static>(&mut self, signal: Signal<T>) -> &mut T {
        self.signals[signal.index]
            .downcast_mut()
            .expect("a signal's handle has its value's type")
    }

    fn run(&mut self, index: usize) {
        // An effect that sets a signal it reads isn't run again inside itself. One that removes
        // its own owner is dropped.
        if let Some(mut effect) = self.effects[index].take() {
            effect(self);
            if self.owners[index].is_none_or(|owner| self.contains(owner)) {
                self.effects[index] = Some(effect);
            }
        }
    }

    fn descendants(&self, id: Id) -> Vec<Id> {
        let mut all = vec![id];
        let mut i = 0;
        while let Some(&at) = all.get(i) {
            all.extend_from_slice(self.children(at));
            i += 1;
        }
        all
    }

    fn node(&self, id: Id) -> &Node {
        self.nodes[id.0 as usize]
            .as_ref()
            .expect("an id names an element still in its tree")
    }

    fn node_mut(&mut self, id: Id) -> &mut Node {
        self.nodes[id.0 as usize]
            .as_mut()
            .expect("an id names an element still in its tree")
    }
}
