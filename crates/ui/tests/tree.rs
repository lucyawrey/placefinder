use std::collections::BTreeSet;

use ui::{Changes, Color, Element, Heading, Kind, Space, TextSize, Tree};

fn text(words: &str) -> Element {
    Element {
        text: words.into(),
        ..Element::new(Kind::Text)
    }
}

#[test]
fn builds_changes_and_removes_elements_reporting_each_change() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let root = tree.root();
    let panel = tree.append(root, Element::new(Kind::Box));
    let label = tree.append(panel, text("a"));
    assert_eq!(tree.children(panel), [label]);
    assert_eq!(
        tree.take_changes(),
        Changes {
            updated: BTreeSet::from([root, panel, label]),
            removed: vec![],
            reordered: BTreeSet::from([root, panel]),
        }
    );

    tree.update(label, |e| e.text = "b".into());
    assert_eq!(tree.element(label).text, "b");
    assert_eq!(tree.take_changes().updated, BTreeSet::from([label]));

    tree.remove(panel);
    assert!(!tree.contains(label));
    assert_eq!(tree.children(root), []);
    assert_eq!(
        tree.take_changes(),
        Changes {
            updated: BTreeSet::new(),
            removed: vec![panel, label],
            reordered: BTreeSet::from([root]),
        }
    );
}

#[test]
fn text_properties_inherit_and_others_dont() {
    let mut tree = Tree::new(Element {
        color: Some(Color::Accent),
        padding: Some(Space::L),
        ..Element::new(Kind::Box)
    });
    let root = tree.root();
    let label = tree.append(root, text("a"));
    assert_eq!(tree.color(label), Color::Accent);
    assert_eq!(tree.font_size(label), TextSize::M);
    assert_eq!(tree.element(label).padding, None);
    tree.take_changes();

    tree.update(root, |e| e.font_size = Some(TextSize::Xl));
    assert_eq!(tree.font_size(label), TextSize::Xl);
    assert_eq!(tree.take_changes().updated, BTreeSet::from([root, label]));
}

#[test]
fn a_heading_sets_the_font_size_unless_font_size_is_given() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let root = tree.root();
    let heading = tree.append(
        root,
        Element {
            heading: Some(Heading::H2),
            ..text("a")
        },
    );
    assert_eq!(tree.font_size(heading), TextSize::L);
    tree.update(heading, |e| e.font_size = Some(TextSize::S));
    assert_eq!(tree.font_size(heading), TextSize::S);
}

#[test]
fn tokens_resolve_to_values_and_numbers_pass_through() {
    assert!(Space::S.px() < Space::M.px() && Space::M.px() < Space::L.px());
    assert_eq!(Space::Px(12.0).px(), 12.0);
    assert_eq!(TextSize::Px(9.0).px(), 9.0);
    assert_eq!(Color::Rgb(255, 0, 51).rgba(), [1.0, 0.0, 0.2, 1.0]);
    assert_eq!(Color::Clear.rgba()[3], 0.0);
}

#[test]
fn a_bound_field_follows_its_signal_and_nothing_else_changes() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let root = tree.root();
    let label = tree.append(root, text(""));
    let other = tree.append(root, text("other"));
    let name = tree.signal(String::from("a"));
    tree.bind(label, name, |e, words| e.text = words);
    assert_eq!(tree.element(label).text, "a");
    tree.take_changes();

    tree.set(name, "b".into());
    assert_eq!(tree.element(label).text, "b");
    assert_eq!(tree.element(other).text, "other");
    assert_eq!(tree.take_changes().updated, BTreeSet::from([label]));

    tree.remove(label);
    tree.set(name, "c".into());
}

#[test]
fn an_effect_reruns_when_a_signal_it_reads_is_set() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let count = tree.signal(1);
    let doubled = tree.signal(0);
    tree.effect(&[count.id()], move |t| {
        let n = *t.get(count);
        t.set(doubled, n * 2);
    });
    assert_eq!(*tree.get(doubled), 2);
    tree.set(count, 5);
    assert_eq!(*tree.get(doubled), 10);
}

#[test]
fn a_bound_effect_stops_when_its_element_is_removed() {
    use std::sync::atomic::{AtomicU32, Ordering};

    static RUNS: AtomicU32 = AtomicU32::new(0);
    let mut tree = Tree::new(Element::new(Kind::Box));
    let label = tree.append(tree.root(), text(""));
    let name = tree.signal(String::new());
    tree.bind(label, name, |e, words| {
        RUNS.fetch_add(1, Ordering::Relaxed);
        e.text = words;
    });
    tree.remove(label);
    tree.set(name, "b".into());
    assert_eq!(RUNS.load(Ordering::Relaxed), 1);
    tree.bind(label, name, |e, words| e.text = words);
}

#[test]
fn an_element_is_found_by_its_id() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let go = tree.append(
        tree.root(),
        Element {
            id: "go".into(),
            ..Element::new(Kind::Button)
        },
    );
    assert_eq!(tree.find("go"), Some(go));
    assert_eq!(tree.find("stop"), None);
    tree.remove(go);
    assert_eq!(tree.find("go"), None);
}

fn words(tree: &Tree, id: ui::Id) -> Vec<String> {
    tree.children(id)
        .iter()
        .map(|&c| tree.element(c).text.clone())
        .collect()
}

#[test]
fn a_list_keeps_one_child_per_key_through_inserts_removals_and_moves() {
    let mut tree = Tree::new(Element::new(Kind::Box));
    let root = tree.root();
    let items = tree.signal(vec!["a", "b", "c"]);
    tree.list(
        root,
        items,
        |item| *item,
        |tree, parent, item| tree.append(parent, text(item)),
    );
    assert_eq!(words(&tree, root), ["a", "b", "c"]);
    let [a, _, c] = *tree.children(root) else {
        panic!()
    };

    tree.set(items, vec!["c", "d", "a", "d"]);
    assert_eq!(words(&tree, root), ["c", "d", "a"]);
    assert_eq!(tree.children(root)[0], c);
    assert_eq!(tree.children(root)[2], a);

    tree.set(items, vec![]);
    assert_eq!(tree.children(root), []);
    assert!(!tree.contains(a));
}
