use ui::{Color, Kind, ReadError, Space, Tree, read};

fn kinds(tree: &Tree, id: ui::Id) -> Vec<Kind> {
    tree.children(id)
        .iter()
        .map(|&c| tree.element(c).kind)
        .collect()
}

#[test]
fn a_cml_file_loads_into_the_tree() {
    let tree = read(
        "page.cml",
        "<Box padding=M background=Rgb(1, 2, 3)>
          <Text color=Accent><Span>Go to </Span><Break/><Link target=\"meadow\">Meadow</Link></Text>
          <Button>Save</Button>
          <TextInput value=\"x\"/>
          <Image src=\"art/a.png\" width=Px(40)/>
        </Box>",
    )
    .unwrap();
    let root = tree.root();
    assert_eq!(tree.element(root).padding, Some(Space::M));
    assert_eq!(tree.element(root).background, Some(Color::Rgb(1, 2, 3)));
    use Kind::*;
    assert_eq!(kinds(&tree, root), [Text, Button, TextInput, Image]);
    let line = tree.children(root)[0];
    assert_eq!(kinds(&tree, line), [Span, Break, Link]);
    let [span, _, link] = tree.children(line) else {
        panic!()
    };
    assert_eq!(tree.element(*span).text, "Go to ");
    assert_eq!(tree.element(*link).target, "meadow");
    assert_eq!(tree.color(*link), Color::Accent);
    assert_eq!(tree.element(tree.children(root)[1]).text, "Save");
}

#[test]
fn a_wrong_field_or_unknown_token_is_refused_with_checks_error() {
    for (page, code) in [
        ("<Box colour=Accent/>", "unknown_argument"),
        ("<Box padding=Huge/>", "unknown_name"),
    ] {
        match read("page.cml", page) {
            Err(ReadError::Invalid(e)) => assert!(e.contains(code), "{page}: {e}"),
            other => panic!("{page}: {:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn spans_go_only_in_text_and_text_holds_only_spans_and_links() {
    for page in [
        "<Box><Span>a</Span></Box>",
        "<Text><Box/></Text>",
        "<Span>a</Span>",
        "<Box><Break/></Box>",
    ] {
        assert!(
            matches!(read("page.cml", page), Err(ReadError::Misplaced(_))),
            "{page}"
        );
    }
}

#[test]
fn an_image_outside_the_places_folder_is_refused() {
    assert!(read("page.cml", "<Image src=\"a/../b.png\"/>").is_ok());
    for src in ["../b.png", "a/../../b.png", "C:/b.png"] {
        assert_eq!(
            read("page.cml", &format!("<Image src=\"{src}\"/>")).err(),
            Some(ReadError::OutsidePlace(src.into()))
        );
    }
    assert_eq!(
        read("page.cml", r#"<Image src="..\\b.png"/>"#).err(),
        Some(ReadError::OutsidePlace(r"..\b.png".into()))
    );
}

#[test]
fn controls_and_their_fields_load() {
    use ui::{Kind::*, Length, Position, Scroll, Value};
    let tree = read(
        "page.cml",
        r#"<Box id="page" scroll=Vertical>
          <Toggle id="sound" checked=true text="Sound"/>
          <Select value="b"><Item value="a" text="A"/><Item value="b" text="B"/></Select>
          <Slider value=0.5 min=0.0 max=2.0 step=0.25/>
          <TextInput value="x" select_all_on_focus=true/>
          <Text position=Absolute top=Percent(100.0) left=Px(8.0)>status</Text>
        </Box>"#,
    )
    .unwrap();
    let root = tree.root();
    assert_eq!(tree.find("sound"), Some(tree.children(root)[0]));
    assert_eq!(tree.element(root).scroll, Some(Scroll::Vertical));
    assert_eq!(
        kinds(&tree, root),
        [Toggle, Select, Slider, TextInput, Text]
    );
    let [toggle, select, slider, input, status] = *tree.children(root) else {
        panic!()
    };
    assert!(tree.element(toggle).checked);
    assert_eq!(tree.element(select).value, Value::Text("b".into()));
    assert_eq!(kinds(&tree, select), [Item, Item]);
    let slider = tree.element(slider);
    assert_eq!(
        (slider.value.number(), slider.min, slider.max, slider.step),
        (0.5, 0.0, 2.0, 0.25)
    );
    assert!(tree.element(input).select_all_on_focus);
    assert_eq!(tree.element(status).position, Some(Position::Absolute));
    assert_eq!(tree.element(status).top, Some(Length::Percent(100.0)));
}

#[test]
fn ids_are_unique_within_a_file() {
    assert_eq!(
        read("page.cml", r#"<Box id="a"><Text id="a"/></Box>"#).err(),
        Some(ReadError::DuplicateId("a".into()))
    );
    assert!(read("page.cml", r#"<Box><Text/><Text/></Box>"#).is_ok());
}

#[test]
fn items_go_only_in_selects_and_selects_hold_only_items() {
    for page in [
        r#"<Box><Item value="a" text="A"/></Box>"#,
        r#"<Select><Box/></Select>"#,
    ] {
        assert!(
            matches!(read("page.cml", page), Err(ReadError::Misplaced(_))),
            "{page}"
        );
    }
}

#[test]
fn icons_and_the_fields_for_the_browsers_look_load() {
    use ui::{Font, IconName};
    let tree = read(
        "page.cml",
        r#"<Box shadow=true font=Mono>
          <Box pressable=true quiet=true disabled=true tooltip="Back"><Icon icon=ChevronLeft/></Box>
          <Select row=true><Item value="a" text="A" icon=House/></Select>
          <Text heading=H1 bold=true>Title</Text>
        </Box>"#,
    )
    .unwrap();
    let [back, select, title] = *tree.children(tree.root()) else {
        panic!()
    };
    assert_eq!(tree.element(back).tooltip, "Back");
    assert!(!tree.element(back).focusable());
    let icon = |id| tree.element(tree.children(id)[0]).icon;
    assert_eq!(icon(back), Some(IconName::ChevronLeft));
    assert_eq!(icon(select), Some(IconName::House));
    assert_eq!(
        (tree.font(back), tree.font(title)),
        (Font::Mono, Font::Heading)
    );
    assert!(tree.bold(title) && !tree.bold(back));
}
