use std::collections::{HashMap, HashSet};

use check_core::Files;
use check_core::ast::{DataFile, Expr, ExprKind};
use check_core::diag::Severity;
use check_serde::Data;
use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde::de::value::Error as NotAKind;

use crate::element::{Element, Kind};
use crate::params::{Fill, Params, named_in};
use crate::tree::{Id, Tree};

const CLASS: &str = include_str!("ui.check");
/// Puts components in the namespace `ui.check` is in, so they can't take a name it has.
const PACKAGE: &str = "namespace ui";
/// The most elements a page can have once its components are filled in. Each place a component
/// puts a list of elements in counts as one too, so nested components can't repeat empty lists
/// without end.
const MOST_ELEMENTS: usize = 10_000;
/// The most component files a page can use, so a server that names a new one in each can't keep it
/// loading forever.
const MOST_COMPONENTS: usize = 1_000;
/// The most elements inside each other, since reading much deeper ones overflows the stack, which
/// closes the app. A list of elements passed on by a component counts as one.
const MOST_NESTED: usize = 50;

#[derive(Debug, PartialEq)]
pub enum ReadError {
    /// Check's error, which it formats for people.
    Invalid(String),
    /// A `Span` or `Break` outside a `Text`, a `Text` holding something other than spans, breaks
    /// and links, or an `Item` outside a `Select`, or a `Select` holding something else.
    Misplaced(Kind),
    /// Two elements with this `id`.
    DuplicateId(String),
    /// An image whose `src` climbs out of the Place's folder.
    OutsidePlace(String),
    /// A tag that's neither an element nor a component, and the file it's in.
    UnknownTag { name: String, file: String },
    /// A component whose file has no `<Script>`.
    NoScript(String),
    /// A component that holds itself, directly or through others.
    HoldsItself(String),
    /// A component with a parameter whose default value makes a component.
    ComponentInDefault(String),
    /// More components than the number it gives.
    TooManyComponents(usize),
    /// More elements than the number it gives, once components are filled in.
    TooManyElements(usize),
    /// Elements nested deeper than the number it gives, once components are filled in.
    NestedTooDeep(usize),
}

/// Reads a `.cml` file, checked against `ui.check`, into a tree.
pub fn read(path: &str, text: &str) -> Result<Tree, ReadError> {
    read_with(path, text, |_| Ok(None))
}

/// Reads a `.cml` file that can use components. `component` gives the text of a component's file,
/// or none if there's no such file, and is called once for each component used, by the page or by
/// another component.
pub fn read_with(
    path: &str,
    text: &str,
    mut component: impl FnMut(&str) -> Result<Option<String>, ReadError>,
) -> Result<Tree, ReadError> {
    let folder = path.rfind('/').map_or("./", |end| &path[..=end]);
    let mut files = UiFiles(HashMap::from([
        ("ui.check".into(), CLASS.into()),
        ("package.con".into(), PACKAGE.into()),
    ]));
    let (page, _) = parse(path, text);
    let mut tags = component_tags(path, text, &page.value);
    let mut classes = Vec::new();
    let mut values = vec![page.value];
    while let Some((name, used_in)) = tags.pop() {
        let file = format!("{name}.cmlx");
        if files.0.contains_key(&file) {
            continue;
        }
        if classes.len() == MOST_COMPONENTS {
            return Err(ReadError::TooManyComponents(MOST_COMPONENTS));
        }
        let Some(text) = component(&name)? else {
            return Err(ReadError::UnknownTag {
                name,
                file: used_in,
            });
        };
        let (parsed, is_broken) = parse(&file, &text);
        // Without one it's any Check expression, which would run. Check reports a broken file.
        if parsed.component.is_none() && !is_broken {
            return Err(ReadError::NoScript(name));
        }
        tags.extend(component_tags(&file, &text, &parsed.value));
        files.0.insert(file, text);
        classes.push(parsed.component);
        values.push(parsed.value);
    }
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for (name, _) in values.iter().flat_map(calls) {
        *uses.entry(name).or_default() += 1;
    }
    // Check makes the defaults again for each use, before `Builder` counts any elements, so they
    // could fill the memory.
    let mut elements_in_defaults = 0;
    for class in classes.iter().flatten() {
        let defaults = class
            .fields
            .iter()
            .filter_map(|field| field.default.as_ref());
        for (made, _) in defaults.flat_map(calls) {
            if files.0.contains_key(&format!("{made}.cmlx")) {
                return Err(ReadError::ComponentInDefault(class.name.clone()));
            }
            if kind(made).is_some() {
                elements_in_defaults += uses.get(class.name.as_str()).unwrap_or(&0);
            }
        }
    }
    if elements_in_defaults > MOST_ELEMENTS {
        return Err(ReadError::TooManyElements(MOST_ELEMENTS));
    }
    let (page, components) =
        check_serde::data_and_components(&files, folder, "ui", path, text, "ui.Element")
            .map_err(|e| ReadError::Invalid(e.to_string()))?;
    let mut builder = Builder {
        components: &components,
        uses: vec![Use::default()],
        tree: None,
        params: Params {
            uses: vec![HashMap::new()],
            ..Params::default()
        },
        elements_left: MOST_ELEMENTS,
        depth: 0,
    };
    builder.add(None, &page, 0)?;
    let mut tree = builder.tree.expect("Check reads a page as one element");
    tree.params = builder.params;
    check(&tree, tree.root(), None, &mut HashSet::new())?;
    Ok(tree)
}

/// `ui.check` and the component files by name, found whatever folder they're looked for in, so
/// errors name them as if they were all beside the page.
struct UiFiles(HashMap<String, String>);

impl Files for UiFiles {
    fn read(&self, path: &str) -> Option<String> {
        self.0.get(path.rsplit('/').next()?).cloned()
    }

    fn list(&self, _dir: &str) -> Option<Vec<String>> {
        let mut names: Vec<String> = self.0.keys().cloned().collect();
        // A component that takes a name `ui.check` has is the one in the wrong.
        names.sort_by_key(|name| (name != "ui.check", name.clone()));
        Some(names)
    }
}

/// The file, and whether it has errors.
fn parse(path: &str, text: &str) -> (DataFile, bool) {
    let mut found = Vec::new();
    let file = check_core::parser::parse_data_file(path, text, 0, &mut 0, &mut found);
    let is_broken = found.iter().any(|d| d.severity == Severity::Error);
    (file, is_broken)
}

/// The names of the tags in `file` that aren't built in, each with `file`.
fn component_tags(file: &str, text: &str, value: &Expr) -> Vec<(String, String)> {
    calls(value)
        .into_iter()
        // Attributes hold calls too, such as `Px(4.0)`.
        .filter(|(name, start)| text[*start..].starts_with('<') && kind(name).is_none())
        .map(|(name, _)| (name.into(), file.into()))
        .collect()
}

/// The names of the classes and variants a value is made with, and where in the file each is.
fn calls(value: &Expr) -> Vec<(&str, usize)> {
    let start = value.span.start;
    let (name, inside): (_, Vec<&Expr>) = match &value.kind {
        ExprKind::Call(called, args) => {
            let name = match &called.kind {
                ExprKind::Name(name) => Some(name),
                _ => None,
            };
            (name, args.iter().map(|arg| &arg.value).collect())
        }
        ExprKind::Method(_, name, args) => {
            (Some(name), args.iter().map(|arg| &arg.value).collect())
        }
        ExprKind::Record(args) => (None, args.iter().map(|arg| &arg.value).collect()),
        ExprKind::List(items) | ExprKind::FieldTag(items) => (None, items.iter().collect()),
        ExprKind::Map(entries) => (None, entries.iter().flat_map(|(k, v)| [k, v]).collect()),
        _ => (None, Vec::new()),
    };
    name.map(|name| (name.as_str(), start))
        .into_iter()
        .chain(inside.into_iter().flat_map(calls))
        .collect()
}

fn kind(name: &str) -> Option<Kind> {
    Kind::deserialize(IntoDeserializer::<NotAKind>::into_deserializer(name)).ok()
}

fn check<'a>(
    tree: &'a Tree,
    at: Id,
    parent: Option<Kind>,
    ids: &mut HashSet<&'a str>,
) -> Result<(), ReadError> {
    let element = tree.element(at);
    let kind = element.kind;
    let inline = matches!(kind, Kind::Span | Kind::Break | Kind::Link);
    let text_only = matches!(kind, Kind::Span | Kind::Break);
    let text_misplaced =
        (text_only && parent != Some(Kind::Text)) || (parent == Some(Kind::Text) && !inline);
    let item_misplaced = (kind == Kind::Item) != (parent == Some(Kind::Select));
    if text_misplaced || item_misplaced {
        return Err(ReadError::Misplaced(kind));
    }
    if kind == Kind::Image && !place::address::inside_place(&element.src) {
        return Err(ReadError::OutsidePlace(element.src.clone()));
    }
    let id = element.id.as_str();
    if !id.is_empty() && !ids.insert(id) {
        return Err(ReadError::DuplicateId(id.into()));
    }
    tree.children(at)
        .iter()
        .try_for_each(|&child| check(tree, child, Some(kind), ids))
}

/// Builds a tree from a page's value, putting each component's elements where it's used.
struct Builder<'a> {
    components: &'a HashMap<String, Data>,
    /// The page, then each component use.
    uses: Vec<Use<'a>>,
    tree: Option<Tree>,
    params: Params,
    elements_left: usize,
    depth: usize,
}

#[derive(Default)]
struct Use<'a> {
    component: &'a str,
    /// Each parameter's value, and the use whose file it's written in.
    params: HashMap<&'a str, (&'a Data, usize)>,
    /// The use whose file this one is written in.
    user: usize,
}

impl<'a> Builder<'a> {
    /// Adds the elements in `value`, which is written in the file of `user`.
    fn add(&mut self, parent: Option<Id>, value: &'a Data, user: usize) -> Result<(), ReadError> {
        if let Data::List(items) = value {
            return items
                .iter()
                .try_for_each(|item| self.add(parent, item, user));
        }
        self.elements_left =
            (self.elements_left.checked_sub(1)).ok_or(ReadError::TooManyElements(MOST_ELEMENTS))?;
        if self.depth == MOST_NESTED {
            return Err(ReadError::NestedTooDeep(MOST_NESTED));
        }
        self.depth += 1;
        match value {
            Data::Param(name) => {
                let (value, user) = self.uses[user].params[name.as_str()];
                self.add(parent, value, user)?;
            }
            _ => self.add_element(parent, value, user)?,
        }
        self.depth -= 1;
        Ok(())
    }

    fn add_element(
        &mut self,
        parent: Option<Id>,
        value: &'a Data,
        user: usize,
    ) -> Result<(), ReadError> {
        let (mut name, mut fields) = class(value);
        let mut user = user;
        let mut outermost = None;
        while let Some(body) = self.components.get(name) {
            user = self.add_use(name, fields, user)?;
            outermost.get_or_insert(user);
            (name, fields) = class(body);
        }
        let mut children = None;
        let (mut field_names, mut values, mut filled) = (Vec::new(), Vec::new(), Vec::new());
        for (field, value) in fields {
            if field == "children" {
                children = Some(value);
                continue;
            }
            if !named_in(value).is_empty() {
                filled.push((field, value));
            }
            field_names.push(field.clone());
            values.push(self.params.resolve(value, user));
        }
        let mut element: Element = check_serde::from_data(Data::Named {
            name: None,
            is_variant: false,
            field_names: Some(field_names),
            fields: values,
        })
        .map_err(|e| ReadError::Invalid(format!("{}{e}", self.path_to_next(parent))))?;
        element.kind = kind(name).expect("every element in `ui.check` is a `Kind`");
        let id = match (&mut self.tree, parent) {
            (Some(tree), Some(parent)) => tree.append(parent, element),
            _ => self.tree.insert(Tree::new(element)).root(),
        };
        self.params
            .fills
            .extend(filled.into_iter().map(|(field, value)| Fill {
                element: id,
                field: field.clone(),
                value: value.clone(),
                user,
            }));
        if let Some(outermost) = outermost {
            self.params.outermost.insert(id, outermost);
        }
        match children {
            Some(children) => self.add(Some(id), children, user),
            None => Ok(()),
        }
    }

    /// Where the next child of `parent` is on the page, such as `children[2].children[0].`.
    fn path_to_next(&self, parent: Option<Id>) -> String {
        let (Some(tree), Some(mut at)) = (&self.tree, parent) else {
            return String::new();
        };
        let mut path = format!("children[{}].", tree.children(at).len());
        while let Some(above) = tree.parent(at) {
            // `at` is still its parent's last child, as elements are added in order.
            path.insert_str(0, &format!("children[{}].", tree.children(above).len() - 1));
            at = above;
        }
        path
    }

    /// Notes a use of a component written in the file of `user`, and gives its number.
    fn add_use(
        &mut self,
        component: &'a str,
        fields: impl Iterator<Item = (&'a String, &'a Data)>,
        user: usize,
    ) -> Result<usize, ReadError> {
        let mut around = user;
        while around != 0 {
            if self.uses[around].component == component {
                return Err(ReadError::HoldsItself(component.into()));
            }
            around = self.uses[around].user;
        }
        let params: HashMap<&str, _> = fields
            .map(|(name, value)| (name.as_str(), (value, user)))
            .collect();
        let holds_elements = |value: &Data| {
            matches!(
                value,
                Data::List(_)
                    | Data::Named {
                        is_variant: false,
                        ..
                    }
            )
        };
        self.params.uses.push(
            params
                .iter()
                .filter(|(_, (value, _))| !holds_elements(value))
                .map(|(name, (value, user))| (name.to_string(), ((*value).clone(), *user)))
                .collect(),
        );
        self.uses.push(Use {
            component,
            params,
            user,
        });
        Ok(self.uses.len() - 1)
    }
}

/// A class value's class and fields.
fn class(value: &Data) -> (&str, impl Iterator<Item = (&String, &Data)>) {
    match value {
        Data::Named {
            name: Some(name),
            field_names: Some(names),
            fields,
            ..
        } => (name, names.iter().zip(fields)),
        _ => unreachable!("Check only lets elements be here"),
    }
}
