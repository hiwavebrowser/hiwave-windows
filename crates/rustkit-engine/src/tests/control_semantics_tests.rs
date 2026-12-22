use super::*;
use rustkit_layout::{Dimensions, DisplayList, Rect};

/// The page's display list, one `Debug` string per command — what
/// `--dump-display-list` writes for a control, and what the renderer is
/// handed.
fn painted(html: &str) -> Vec<String> {
    let e = Engine::new(EngineConfig::default()).expect("engine");
    let d = Document::parse_html(html).expect("parse");
    let mut root = e.build_layout_from_document(&d, &[]);
    let mut cb = Dimensions::default();
    cb.content = Rect::new(0.0, 0.0, 800.0, 600.0);
    root.layout(&cb);
    DisplayList::build(&root)
        .commands
        .iter()
        .map(|c| format!("{c:?}"))
        .collect()
}

#[test]
fn a_password_value_never_reaches_the_display_list() {
    // The control-paint path dropped `input_type`, so a password's value
    // was handed to the renderer (and written to every display-list
    // dump) as plain text. Chrome paints one bullet per character.
    let ops = painted(
        r#"<!DOCTYPE html><body><input type="password" value="hunter2secret">
           <input type="PASSWORD" value="swordfish">
           <input type="text" value="visible text">
           <input type="password" placeholder="Your password"></body>"#,
    );
    let all = ops.join("\n");
    assert!(
        !all.contains("hunter2secret"),
        "password value in the display list:\n{all}"
    );
    assert!(
        !all.contains("swordfish"),
        "type is ASCII case-insensitive:\n{all}"
    );
    let bullets = |n: usize| format!("value: \"{}\"", "\u{2022}".repeat(n));
    assert!(
        all.contains(&bullets(13)),
        "13 characters paint 13 bullets:\n{all}"
    );
    assert!(
        all.contains(&bullets(9)),
        "9 characters paint 9 bullets:\n{all}"
    );
    // Guards: other input types and a password's placeholder still paint.
    assert!(all.contains("visible text"));
    assert!(all.contains("Your password"));
}

#[test]
fn a_list_box_reaches_paint_with_every_option_and_its_selection() {
    // `<select size>` / `<select multiple>` painted as a text input
    // showing one option. Chrome paints a row per option and highlights
    // the selected ones.
    let ops = painted(
        r#"<!DOCTYPE html><body>
           <select multiple size="3"><option>Item 1</option><option selected>Item 2</option>
             <option selected>Item 3</option><option>Item 4</option></select>
           <select size="2"><option selected>one</option><option selected>two</option><option>three</option></select>
           <select size="4"><option>alpha</option><option>beta</option></select>
           <select multiple><option>m1</option><option>m2</option></select></body>"#,
    );
    let boxes: Vec<&String> = ops.iter().filter(|o| o.starts_with("ListBox")).collect();
    assert_eq!(boxes.len(), 4, "four list boxes, got:\n{}", ops.join("\n"));
    assert!(
        boxes[0].contains(r#"options: ["Item 1", "Item 2", "Item 3", "Item 4"]"#),
        "{}",
        boxes[0]
    );
    assert!(
        boxes[0].contains("selected: [1, 2]"),
        "multiple keeps both: {}",
        boxes[0]
    );
    assert!(
        boxes[1].contains("selected: [1]"),
        "single keeps the last: {}",
        boxes[1]
    );
    assert!(
        boxes[2].contains("selected: []"),
        "no fallback to the first option: {}",
        boxes[2]
    );
    assert!(
        boxes[3].contains(r#"options: ["m1", "m2"]"#),
        "{}",
        boxes[3]
    );
    assert!(boxes[3].contains("selected: []"), "{}", boxes[3]);
}

#[test]
fn a_drop_down_reaches_paint_as_a_menu_list() {
    // A `<select>` and an `<input>` were the same command, so the
    // renderer could not draw the arrow.
    let ops = painted(
        r#"<!DOCTYPE html><body>
           <select><option>hours</option><option selected>days</option></select>
           <input value="typed"><textarea>notes</textarea></body>"#,
    );
    let kind_of = |value: &str| {
        let op = ops
            .iter()
            .find(|o| o.contains(&format!("value: \"{value}\"")))
            .unwrap_or_else(|| panic!("no control showing {value}:\n{}", ops.join("\n")));
        ["MenuList", "TextArea", "Password", "Text"]
            .into_iter()
            .find(|k| op.contains(&format!("kind: {k}")))
            .unwrap_or("none")
    };
    assert_eq!(kind_of("days"), "MenuList");
    assert_eq!(kind_of("typed"), "Text");
    assert_eq!(kind_of("notes"), "TextArea");
}
