use deskdive::{
    desktop::Rect,
    som::{SomElement, annotate_frame, filter_and_number, format_compact_ui_list, resolve_center},
};
use image::{Rgba, RgbaImage};

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn element(key: &str, bounds: Rect) -> SomElement {
    SomElement {
        id: 99,
        uia_key: key.into(),
        role: "Button".into(),
        name: key.into(),
        bounds,
        interactive: true,
        enabled: true,
        focused: false,
        editable: None,
    }
}

#[test]
fn filter_numbers_visible_enabled_interactive_elements_in_reading_order() {
    let capture = rect(-200, -100, 200, 100);
    let mut disabled = element("disabled", rect(-180, -90, 10, 10));
    disabled.enabled = false;
    let mut static_text = element("static", rect(-180, -90, 10, 10));
    static_text.interactive = false;
    let elements = vec![
        element("last", rect(-20, -20, 5, 5)),
        disabled,
        element("second", rect(-50, -90, 20, 10)),
        element("first", rect(-210, -90, 30, 10)),
        element("empty", rect(-100, -50, 0, 10)),
        element("outside", rect(0, -50, 20, 10)),
        static_text,
    ];

    let result = filter_and_number(&elements, capture, None);
    assert_eq!(
        result
            .iter()
            .map(|item| (item.id, item.uia_key.as_str()))
            .collect::<Vec<_>>(),
        [(1, "first"), (2, "second"), (3, "last")]
    );
    assert_eq!(result[0].bounds, rect(-210, -90, 30, 10));
    assert_eq!(elements[0].id, 99);
}

#[test]
fn sparse_uia_and_ocr_elements_are_numbered_as_clickable_targets() {
    let capture = rect(-100, 0, 200, 120);
    let sparse_uia = element("uia button", rect(-90, 5, 20, 12));
    let mut library = element(
        "77:ocr:1:library:50000:-60:10:10:8:LIBRARY",
        rect(-60, 10, 10, 8),
    );
    library.name = "LIBRARY".into();
    let mut downloads = element(
        "77:ocr:2:downloads:50000:-110:50:30:12:Downloads",
        rect(-110, 50, 30, 12),
    );
    downloads.name = "Downloads".into();
    let too_small = element("77:ocr:3:tiny:50000:0:80:9:8:Tiny", rect(0, 80, 9, 8));

    let numbered = filter_and_number(&[sparse_uia, library, downloads, too_small], capture, None);
    assert_eq!(numbered.len(), 3);
    assert_eq!(
        numbered.iter().map(|item| item.id).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(numbered[1].role, "ocr_text");
    assert_eq!(numbered[1].uia_key, "ocr:1:library");
    assert_eq!(numbered[1].name, "LIBRARY");
    assert_eq!(numbered[1].bounds, rect(-60, 10, 10, 8));
    assert_eq!(
        resolve_center(&numbered, numbered[1].id, capture),
        Some((-55, 14, rect(-60, 10, 10, 8)))
    );

    assert_eq!(numbered[2].role, "ocr_text");
    assert_eq!(numbered[2].uia_key, "ocr:2:downloads");
    assert_eq!(
        resolve_center(&numbered, numbered[2].id, capture),
        Some((-90, 56, rect(-100, 50, 20, 12)))
    );
}

#[test]
fn filter_enforces_default_explicit_and_absolute_caps() {
    let items: Vec<_> = (0..200)
        .rev()
        .map(|x| element(&x.to_string(), rect(x, 0, 1, 1)))
        .collect();
    let capture = rect(0, 0, 200, 1);
    let default = filter_and_number(&items, capture, None);
    assert_eq!(default.len(), 120);
    assert_eq!((default[0].id, default[0].uia_key.as_str()), (1, "0"));
    assert_eq!(
        (default[119].id, default[119].uia_key.as_str()),
        (120, "119")
    );
    assert_eq!(filter_and_number(&items, capture, Some(3)).len(), 3);
    assert_eq!(filter_and_number(&items, capture, 0).len(), 0);
    assert_eq!(filter_and_number(&items, capture, 999).len(), 120);
    assert!(filter_and_number(&items, rect(0, 0, 0, 1), None).is_empty());
}

#[test]
fn resolve_center_uses_the_visible_part_on_a_negative_monitor() {
    let capture = rect(-200, -100, 180, 150);
    let mut item = element("partially visible", rect(-250, -130, 100, 70));
    item.id = 4;
    let mut outside = element("outside", rect(-20, -100, 10, 10));
    outside.id = 5;
    let items = [item, outside];
    assert_eq!(
        resolve_center(&items, 4, capture),
        Some((-175, -80, rect(-200, -100, 50, 40)))
    );
    assert_eq!(resolve_center(&items, 5, capture), None);
    assert_eq!(resolve_center(&items, 99, capture), None);
    assert_eq!(resolve_center(&items, 4, rect(-200, -100, 0, 150)), None);
}

#[test]
fn clipping_and_center_remain_representable_at_signed_coordinate_limits() {
    let capture = rect(i32::MAX - 4, i32::MIN, 10, 10);
    let mut item = element("edge", rect(i32::MAX - 2, i32::MIN + 3, 9, 4));
    item.id = 1;
    assert_eq!(
        resolve_center(std::slice::from_ref(&item), 1, capture),
        Some((
            i32::MAX - 1,
            i32::MIN + 5,
            rect(i32::MAX - 2, i32::MIN + 3, 3, 4)
        ))
    );
    assert_eq!(filter_and_number(&[item], capture, None).len(), 1);
}

#[test]
fn compact_list_displays_roles_names_and_known_state() {
    let mut save = element("save", rect(0, 0, 1, 1));
    save.id = 1;
    save.name = "Salvar".into();
    let mut search = element("search", rect(0, 0, 1, 1));
    search.id = 2;
    search.role = "Edit".into();
    search.name = "Pesquisar".into();
    search.focused = true;
    search.editable = Some(true);
    assert_eq!(
        format_compact_ui_list(&[save, search], 3000),
        "[1] Button \"Salvar\" | [2] Edit \"Pesquisar\" (focused, editable)"
    );
}

#[test]
fn compact_list_truncates_portuguese_names_at_unicode_character_boundaries() {
    let mut item = element("name", rect(0, 0, 1, 1));
    item.id = 1;
    item.name = "ação çãé ".repeat(12);
    let formatted = format_compact_ui_list(std::slice::from_ref(&item), 3000);
    let displayed = formatted.split('"').nth(1).unwrap();
    assert_eq!(displayed.chars().count(), 48);
    assert_eq!(
        displayed,
        format!("{}…", item.name.chars().take(47).collect::<String>())
    );
    assert!(std::str::from_utf8(formatted.as_bytes()).is_ok());
}

#[test]
fn compact_list_obeys_every_character_budget_without_partial_entries() {
    let mut first = element("first", rect(0, 0, 1, 1));
    first.id = 1;
    first.name = "Ação".into();
    let mut second = element("second", rect(0, 0, 1, 1));
    second.id = 2;
    second.name = "Configuração".into();
    let items = [first, second];
    let one = "[1] Button \"Ação\"";
    let both = "[1] Button \"Ação\" | [2] Button \"Configuração\"";
    for budget in 0..=both.chars().count() + 2 {
        let result = format_compact_ui_list(&items, budget);
        assert!(result.chars().count() <= budget);
        let expected = if budget >= both.chars().count() {
            both
        } else if budget >= one.chars().count() {
            one
        } else {
            ""
        };
        assert_eq!(result, expected, "budget {budget}");
    }
}

#[test]
fn compact_list_escapes_names_and_distinguishes_known_noneditable_state() {
    let mut item = element("quoted", rect(0, 0, 1, 1));
    item.id = 1;
    item.name = "Salvar \"rápido\"\nC:\\ação".into();
    item.editable = Some(false);
    assert_eq!(
        format_compact_ui_list(&[item], 3000),
        "[1] Button \"Salvar \\\"rápido\\\" C:\\\\ação\" (not editable)"
    );
}

#[test]
fn annotation_preserves_source_and_untouched_straight_alpha_pixels() {
    let frame = RgbaImage::from_pixel(256, 192, Rgba([101, 120, 140, 77]));
    let before = frame.clone();
    let capture = rect(0, 0, 256, 192);
    let mut item = element("button", rect(50, 70, 140, 80));
    item.id = 1;
    let annotated = annotate_frame(&frame, capture, &[item]);
    assert!(frame == before, "source image must not be modified");
    assert!(
        annotated != before,
        "the annotated image must contain marks"
    );
    assert_eq!(annotated.get_pixel(0, 0), before.get_pixel(0, 0));
    assert_eq!(annotate_frame(&frame, capture, &[]), frame);
}

#[test]
fn annotation_badges_have_contrast_and_distinct_number_glyphs() {
    let frame = RgbaImage::from_pixel(256, 192, Rgba([127, 127, 127, 255]));
    let capture = rect(0, 0, 256, 192);
    let mut item = element("button", rect(50, 70, 140, 80));
    item.id = 1;
    let one = annotate_frame(&frame, capture, std::slice::from_ref(&item));
    item.id = 2;
    let two = annotate_frame(&frame, capture, &[item]);
    let mut black = false;
    let mut white = false;
    let mut different = 0;
    for y in 46..70 {
        for x in 50..74 {
            let pixel = one.get_pixel(x, y).0;
            black |= pixel == [0, 0, 0, 255];
            white |= pixel == [255, 255, 255, 255];
            different += usize::from(one.get_pixel(x, y) != two.get_pixel(x, y));
        }
    }
    assert!(black && white, "badge needs both dark and light pixels");
    assert!(different > 5, "changing the number must change the glyph");
}

#[test]
fn three_digit_badges_remain_distinct_after_downscaling_to_768_pixels() {
    let frame = RgbaImage::from_pixel(1536, 864, Rgba([127, 127, 127, 255]));
    let capture = rect(0, 0, 1536, 864);
    let mut item = element("button", rect(400, 300, 200, 80));
    item.id = 100;
    let hundred = annotate_frame(&frame, capture, std::slice::from_ref(&item));
    item.id = 120;
    let hundred_twenty = annotate_frame(&frame, capture, &[item]);
    let filter = image::imageops::FilterType::Triangle;
    let hundred = image::imageops::resize(&hundred, 768, 432, filter);
    let hundred_twenty = image::imageops::resize(&hundred_twenty, 768, 432, filter);
    let mut different = 0;
    for y in 126..150 {
        for x in 200..239 {
            different += usize::from(hundred.get_pixel(x, y) != hundred_twenty.get_pixel(x, y));
        }
    }
    assert!(
        different > 20,
        "three-digit labels must remain distinguishable"
    );
}

#[test]
fn annotation_separates_badges_for_coincident_elements_when_space_exists() {
    let frame = RgbaImage::from_pixel(256, 192, Rgba([127, 127, 127, 255]));
    let capture = rect(0, 0, 256, 192);
    let mut first = element("first", rect(50, 70, 140, 80));
    first.id = 1;
    let mut second = first.clone();
    second.id = 2;
    let single = annotate_frame(&frame, capture, std::slice::from_ref(&first));
    let both = annotate_frame(&frame, capture, &[first, second]);
    let mut different = 0;
    for y in 70..94 {
        for x in 50..74 {
            different += usize::from(single.get_pixel(x, y) != both.get_pixel(x, y));
        }
    }
    assert!(different > 80, "the second badge should remain visible");
}

#[test]
fn annotation_projects_negative_source_coordinates_into_a_downscaled_frame() {
    let frame = RgbaImage::from_pixel(400, 200, Rgba([50, 60, 70, 255]));
    let capture = rect(-1000, -500, 2000, 1000);
    let mut item = element("scaled", rect(-500, -250, 200, 100));
    item.id = 1;
    let annotated = annotate_frame(&frame, capture, &[item]);
    assert_ne!(annotated.get_pixel(100, 50), frame.get_pixel(100, 50));
    assert_eq!(annotated.get_pixel(250, 150), frame.get_pixel(250, 150));
}

#[test]
fn annotation_clips_at_frame_edges_and_ignores_empty_or_outside_geometry() {
    let frame = RgbaImage::from_pixel(40, 20, Rgba([80, 90, 100, 255]));
    let capture = rect(-100, -50, 40, 20);
    let mut clipped = element("edge", rect(-110, -60, 20, 20));
    clipped.id = 120;
    let annotated = annotate_frame(&frame, capture, &[clipped]);
    assert_ne!(annotated.get_pixel(0, 0), frame.get_pixel(0, 0));
    let outside = element("outside", rect(-60, -50, 1, 1));
    let empty = element("empty", rect(-100, -50, 0, 10));
    assert_eq!(annotate_frame(&frame, capture, &[outside, empty]), frame);
    assert_eq!(annotate_frame(&frame, rect(0, 0, 0, 10), &[]), frame);
    assert_eq!(
        annotate_frame(&RgbaImage::new(0, 0), capture, &[]).dimensions(),
        (0, 0)
    );
}
