use std::collections::HashMap;

use check_serde::Data;

use crate::icon::IconName;
use crate::tree::Id;

/// A value for a component's parameter.
pub struct Param(pub(crate) Data);

impl From<&str> for Param {
    fn from(text: &str) -> Param {
        Param(Data::Str(text.into()))
    }
}

impl From<String> for Param {
    fn from(text: String) -> Param {
        Param(Data::Str(text))
    }
}

impl From<bool> for Param {
    fn from(on: bool) -> Param {
        Param(Data::Bool(on))
    }
}

impl From<IconName> for Param {
    fn from(icon: IconName) -> Param {
        Param(Data::Named {
            name: Some(format!("{icon:?}")),
            is_variant: true,
            field_names: None,
            fields: Vec::new(),
        })
    }
}

/// The components used in a tree, and the element fields their parameters fill.
#[derive(Default)]
pub(crate) struct Params {
    /// Each use's parameters by name, apart from those holding elements. A value can name
    /// parameters itself: those of the use whose file it's written in, which the number says.
    pub uses: Vec<HashMap<String, (Data, usize)>>,
    /// The use each element is the outermost one of.
    pub outermost: HashMap<Id, usize>,
    pub fills: Vec<Fill>,
}

/// An element's field whose value names parameters of `user`.
pub(crate) struct Fill {
    pub element: Id,
    pub field: String,
    pub value: Data,
    pub user: usize,
}

impl Params {
    /// The value with its parameters filled in.
    pub fn resolve(&self, value: &Data, user: usize) -> Data {
        match value {
            Data::Param(name) => {
                let (value, user) = &self.uses[user][name];
                self.resolve(value, *user)
            }
            Data::Some(value) => Data::Some(Box::new(self.resolve(value, user))),
            Data::Named {
                name,
                is_variant,
                field_names,
                fields,
            } => Data::Named {
                name: name.clone(),
                is_variant: *is_variant,
                field_names: field_names.clone(),
                fields: fields.iter().map(|f| self.resolve(f, user)).collect(),
            },
            _ => value.clone(),
        }
    }

    /// Whether the value depends on the use's parameter, directly or through others.
    pub fn depends(&self, value: &Data, user: usize, on: (usize, &str)) -> bool {
        named_in(value).into_iter().any(|name| {
            let (value, from) = &self.uses[user][name];
            (user, name) == on || self.depends(value, *from, on)
        })
    }
}

/// The parameters a value names.
pub(crate) fn named_in(value: &Data) -> Vec<&str> {
    match value {
        Data::Param(name) => vec![name],
        Data::Some(value) => named_in(value),
        Data::Named { fields, .. } => fields.iter().flat_map(named_in).collect(),
        _ => Vec::new(),
    }
}
