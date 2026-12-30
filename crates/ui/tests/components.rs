use ui::{Direction, IconName, Id, Kind, Length, ReadError, Tree, read_with};

const ROW: &str = "<Script>
  class Row: Element {
    let id: String = \"\"
    let title: String
    let icon: IconName = X
    let height: Float = 56.0
    let children: Element[] = []
  }
</Script>

// A title, and what it's about.
<Box id={id} direction=Horizontal height=Px({height})>
  <Text>{title}</Text>
  {children}
  <Icon icon={icon}/>
</Box>";

fn component(name: &str, params: &str, tags: &str) -> (String, String) {
    let text = format!("<Script>\nclass {name}: Element {{ {params} }}\n</Script>\n{tags}");
    (name.into(), text)
}

fn read(page: &str, components: &[(String, String)]) -> Result<Tree, ReadError> {
    read_with("ui/page.cml", page, |name| {
        Ok((components.iter().find(|(n, _)| n == name)).map(|(_, text)| text.clone()))
    })
}

fn row() -> (String, String) {
    ("Row".into(), ROW.into())
}

fn refused(page: &str, components: &[(String, String)]) -> ReadError {
    (read(page, components).err()).unwrap_or_else(|| panic!("{page} reads"))
}

fn child(tree: &Tree, id: Id, path: &[usize]) -> Id {
    path.iter().fold(id, |id, &i| tree.children(id)[i])
}

#[test]
fn a_component_becomes_its_tags_with_its_children_where_it_puts_them() {
    let page = r#"<Box><Row title="Flying"><Toggle/><Button>Reset</Button></Row></Box>"#;
    let tree = read(page, &[row()]).unwrap();
    let row = child(&tree, tree.root(), &[0]);
    assert_eq!(tree.element(row).direction, Some(Direction::Horizontal));
    assert_eq!(tree.element(row).height, Some(Length::Px(56.0)));
    let kinds: Vec<Kind> = (tree.children(row).iter())
        .map(|&c| tree.element(c).kind)
        .collect();
    assert_eq!(kinds, [Kind::Text, Kind::Toggle, Kind::Button, Kind::Icon]);
    assert_eq!(tree.element(child(&tree, row, &[0])).text, "Flying");
    assert_eq!(
        tree.element(child(&tree, row, &[3])).icon,
        Some(IconName::X)
    );
}

#[test]
fn a_component_passes_its_parameters_and_children_to_another() {
    let outer = component(
        "Outer",
        "let name: String\n let children: Element[] = []",
        "<Row title={name}><Text>first</Text>{children}</Row>",
    );
    let page = r#"<Outer name="a"><Row title="b"/></Outer>"#;
    let mut tree = read(page, &[row(), outer]).unwrap();
    let words = |tree: &Tree, path: &[usize]| {
        let id = child(tree, tree.root(), path);
        tree.element(id).text.clone()
    };
    assert_eq!(words(&tree, &[0]), "a");
    assert_eq!(words(&tree, &[1]), "first");
    assert_eq!(words(&tree, &[2, 0]), "b");
    // `Outer`'s outermost element is a `Row`, and it's `Outer` whose parameters are set.
    tree.set_param(tree.root(), "name", "c");
    assert_eq!(words(&tree, &[0]), "c");
    assert_eq!(words(&tree, &[2, 0]), "b");
}

#[test]
fn setting_a_parameter_changes_only_the_fields_it_fills() {
    let page = r#"<Box><Row id="fly" title="Flying"/><Row title="Noclip"/></Box>"#;
    let mut tree = read(page, &[row()]).unwrap();
    let fly = tree.find("fly").unwrap();
    let [title, icon] = [0, 1].map(|i| child(&tree, fly, &[i]));
    tree.update(title, |e| e.hidden = true);
    tree.take_changes();

    tree.set_param(fly, "title", "Fly");
    assert_eq!(tree.element(title).text, "Fly");
    assert!(tree.element(title).hidden);
    assert_eq!(tree.take_changes().updated, [title].into());

    let shown = tree.signal(IconName::House);
    tree.bind_param(fly, "icon", shown);
    assert_eq!(tree.element(icon).icon, Some(IconName::House));
    tree.set(shown, IconName::Clock);
    assert_eq!(tree.element(icon).icon, Some(IconName::Clock));
    let other = child(&tree, tree.root(), &[1, 1]);
    assert_eq!(tree.element(other).icon, Some(IconName::X));

    tree.remove(title);
    tree.set_param(fly, "title", "Gone");
    tree.remove(fly);
    tree.set(shown, IconName::X);
}

#[test]
fn a_tag_with_no_element_or_component_is_refused_with_its_file() {
    let unknown = |name: &str, file: &str| ReadError::UnknownTag {
        name: name.into(),
        file: file.into(),
    };
    assert_eq!(
        refused("<Box><Rwo/></Box>", &[row()]),
        unknown("Rwo", "ui/page.cml")
    );
    let outer = component("Outer", "", "<Box><Missing/></Box>");
    assert_eq!(
        refused("<Outer/>", &[outer]),
        unknown("Missing", "Outer.cmlx")
    );
    assert!(ui::read("page.cml", "<Row/>").is_err());
}

#[test]
fn a_component_that_holds_itself_is_refused() {
    let holds = |name: &str| ReadError::HoldsItself(name.into());
    let a = component("A", "", "<Box><A/></Box>");
    assert_eq!(refused("<A/>", &[a]), holds("A"));
    let a = component("A", "", "<B/>");
    let b = component(
        "B",
        "",
        "<Row title=\"\"><children><Box><A/></Box></children></Row>",
    );
    assert_eq!(refused("<Box><A/></Box>", &[a, b, row()]), holds("A"));
    let page = r#"<Row title="a"><Row title="b"/></Row>"#;
    assert!(read(page, &[row()]).is_ok());
}

#[test]
fn a_page_has_a_limit_on_its_elements_with_components_filled_in() {
    let children = "let children: Element[] = []";
    let twice = |tags: &str| {
        let mut components = vec![component("C0", children, "<Box>{children}</Box>")];
        for i in 1..40 {
            let tags = tags.replace("Next", &format!("C{}", i - 1));
            components.push(component(&format!("C{i}"), children, &tags));
        }
        components
    };
    for tags in [
        "<Box><Next/><Next/></Box>",
        "<Next>{children}{children}</Next>",
    ] {
        assert_eq!(
            refused("<C39/>", &twice(tags)),
            ReadError::TooManyElements(10_000),
            "{tags}"
        );
    }
}

#[test]
fn elements_in_defaults_count_towards_the_limit_for_each_use() {
    let boxes = vec!["Box()"; 100].join(", ");
    let inside = format!("let inside: Element[] = [{boxes}]");
    let a = [component("A", &inside, "<Box/>")];
    let page = |uses| format!("<Box>{}</Box>", "<A/>".repeat(uses));
    assert!(read(&page(100), &a).is_ok());
    assert_eq!(refused(&page(101), &a), ReadError::TooManyElements(10_000));
}

#[test]
fn a_page_has_a_limit_on_how_deep_its_elements_go_with_components_filled_in() {
    let nested = |depth| format!("{}{}", "<Box>".repeat(depth), "</Box>".repeat(depth));
    assert!(read(&nested(50), &[]).is_ok());
    assert_eq!(refused(&nested(51), &[]), ReadError::NestedTooDeep(50));
    let tags = "<Box><Box>{children}</Box></Box>";
    let a = [component("A", "let children: Element[] = []", tags)];
    let page = format!("{}{}", "<A>".repeat(30), "</A>".repeat(30));
    assert_eq!(refused(&page, &a), ReadError::NestedTooDeep(50));
}

#[test]
fn a_components_file_holds_a_script_and_no_code() {
    let no_script = ("A".to_string(), "<Text>a</Text>".to_string());
    assert_eq!(
        refused("<A/>", &[no_script]),
        ReadError::NoScript("A".into())
    );
    let code = component("A", "let n: Int = 1", "<Text>{\"{n + 1}\"}</Text>");
    let own_name = ("A".to_string(), ROW.to_string());
    let color = component("Color", "", "<Box/>");
    let unclosed = ("A".to_string(), "<Script>class A: Element {".to_string());
    for (component, error) in [
        (code, "code_in_component"),
        (own_name, "bad_component"),
        (color, "duplicate_name"),
        (unclosed, "unclosed_tag"),
    ] {
        let page = format!("<{}/>", component.0);
        let file = format!("ui/{}.cmlx:", component.0);
        match refused(&page, &[component]) {
            ReadError::Invalid(e) => assert!(e.contains(error) && e.contains(&file), "{e}"),
            other => panic!("{error}: {other:?}"),
        }
    }
}

#[test]
fn a_default_that_makes_a_component_is_refused() {
    for (class, default) in [
        ("Element[]", "[A()]"),
        ("Element[]", "[Box(children=[B()])]"),
        ("Element[]", "[ui.B()]"),
        ("Map<String, Element>", "[\"b\" = B()]"),
    ] {
        let script = format!("let inside: {class} = {default}");
        let a = component("A", &script, "<Box><B/></Box>");
        let b = component("B", "", "<Box/>");
        assert_eq!(
            refused("<A/>", &[a, b]),
            ReadError::ComponentInDefault("A".into()),
            "{default}"
        );
    }
}

#[test]
fn a_page_has_a_limit_on_the_components_it_uses() {
    let next = |name: &str| {
        let i: usize = name[1..].parse().unwrap();
        Ok(Some(
            component(name, "", &format!("<Box><C{}/></Box>", i + 1)).1,
        ))
    };
    assert_eq!(
        read_with("page.cml", "<C0/>", next).err(),
        Some(ReadError::TooManyComponents(1_000))
    );
}

#[test]
fn a_number_out_of_range_says_where_it_is() {
    let page = "<Box><Text>a</Text><Box><Text color=Rgb(300, 0, 0)>b</Text></Box></Box>";
    match refused(page, &[]) {
        ReadError::Invalid(e) => assert!(e.starts_with("children[1].children[0].color"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_use_and_its_component_are_checked_like_built_in_elements() {
    for (page, error) in [
        ("<Row/>", "wrong_arguments"),
        ("<Row title=5/>", "type_mismatch"),
        ("<Row title=\"a\" colour=5/>", "unknown_argument"),
    ] {
        match refused(page, &[row()]) {
            ReadError::Invalid(e) => assert!(e.contains(error), "{page}: {e}"),
            other => panic!("{page}: {other:?}"),
        }
    }
    let span = component("Words", "let text: String", "<Span text={text}/>");
    let words = [span];
    assert!(read("<Text><Words>a</Words></Text>", &words).is_ok());
    assert_eq!(
        refused("<Box><Words>a</Words></Box>", &words),
        ReadError::Misplaced(Kind::Span)
    );
    let page = r#"<Box><Row id="a" title=""/><Row id="a" title=""/></Box>"#;
    assert_eq!(refused(page, &[row()]), ReadError::DuplicateId("a".into()));
    let picture = component("Picture", "let src: String", "<Image src={src}/>");
    assert_eq!(
        refused(r#"<Picture src="../a.png"/>"#, &[picture]),
        ReadError::OutsidePlace("../a.png".into())
    );
}
