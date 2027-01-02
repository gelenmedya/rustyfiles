use super::*;
use crate::thumbs::Bgra;

/// Nobody asks for an end.
const ON: &dyn Fn() -> bool = &|| false;

/// A text DXF: a header, the TABLES and BLOCKS given, and the entities, each as "code value" lines.
fn file(tables: &str, blocks: &str, entities: &str) -> Vec<u8> {
    let section = |name: &str, body: &str| format!("0 SECTION\n2 {name}\n{body}\n0 ENDSEC\n");
    let header = "9 $ACADVER\n1 AC1032\n9 $INSUNITS\n70 4";
    let all = section("HEADER", header) + &section("TABLES", tables) + &section("BLOCKS", blocks) + &section("ENTITIES", entities) + "0 EOF\n";
    // (written here in one line each, in the file in two)
    all.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().replacen(' ', "\r\n", 1) + "\r\n").collect::<String>().into_bytes()
}

fn entities(e: &str) -> Drawing {
    dxf::read(&file("", "", e), ON).expect("a drawing")
}

fn paint(d: &Drawing, long: u32) -> Bgra {
    let (w, h) = d.pixels(long);
    d.draw([0.0, 0.0, 1.0, 1.0], 0, w, h, ON).unwrap()
}

/// Whether anything is drawn within two pixels of a place of the drawing.
fn drawn(d: &Drawing, b: &Bgra, at: P) -> bool {
    let [left, bottom, right, top] = d.sheet;
    let x = ((at[0] - left) / (right - left) * b.width as f64) as i64;
    let y = ((top - at[1]) / (top - bottom) * b.height as f64) as i64;
    let ground = &b.data[..4];
    (-2..=2).any(|dy| {
        (-2..=2).any(|dx| {
            let (x, y) = (x + dx, y + dy);
            x >= 0 && y >= 0 && x < b.width as i64 && y < b.height as i64 && {
                let i = (y as usize * b.width as usize + x as usize) * 4;
                &b.data[i..i + 4] != ground
            }
        })
    })
}

fn close(a: P, b: P) -> bool {
    (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6
}

fn lines(d: &Drawing) -> Vec<(P, P)> {
    d.items.iter().filter_map(|i| if let Shape::Line(a, b) = i.shape { Some((a, b)) } else { None }).collect()
}

#[test]
fn lines_circles_and_arcs_are_where_they_say() {
    let d = entities(
        "0 LINE\n10 0\n20 0\n11 100\n21 0
         0 CIRCLE\n10 50\n20 50\n40 20
         0 ARC\n10 0\n20 50\n40 10\n50 0\n51 90",
    );
    let b = paint(&d, 400);
    assert!(drawn(&d, &b, [50.0, 0.0]));
    assert!(drawn(&d, &b, [70.0, 50.0]) && drawn(&d, &b, [50.0, 70.0]) && drawn(&d, &b, [30.0, 50.0]));
    assert!(!drawn(&d, &b, [50.0, 50.0]), "a circle is not filled");
    let half = std::f64::consts::FRAC_1_SQRT_2 * 10.0;
    assert!(drawn(&d, &b, [half, 50.0 + half]) && !drawn(&d, &b, [half, 50.0 - half]), "only the arc's own quarter");
    assert_eq!(d.unit, "mm");
}

/// A polyline of two points and a bulge of 1 is half a circle, to the right of the way from the first to the second.
#[test]
fn a_bulge_is_an_arc() {
    let d = entities("0 LWPOLYLINE\n90 2\n70 1\n10 0\n20 0\n42 1\n10 10\n20 0\n42 0");
    let Shape::Arc(a) = &d.items[0].shape else { panic!("{:?}", d.items) };
    assert!(close(a.point(0, 2), [0.0, 0.0]) && close(a.point(1, 2), [5.0, -5.0]) && close(a.point(2, 2), [10.0, 0.0]));
    // (closed: a straight line back)
    assert_eq!(lines(&d), [([10.0, 0.0], [0.0, 0.0])]);
}

#[test]
fn a_spline_begins_and_ends_at_its_first_and_last_points() {
    let d = entities("0 SPLINE\n71 3\n40 0\n40 0\n40 0\n40 0\n40 1\n40 1\n40 1\n40 1\n10 0\n20 0\n10 0\n20 10\n10 10\n20 10\n10 10\n20 0");
    let Shape::Path(p) = &d.items[0].shape else { panic!() };
    assert!(close(p[0], [0.0, 0.0]) && close(*p.last().unwrap(), [10.0, 0.0]));
    assert!(p.iter().any(|p| close(*p, [5.0, 7.5])), "the middle of this Bézier curve");
}

#[test]
fn a_block_is_put_in_its_place_with_its_layer_and_colour() {
    let blocks = "0 BLOCK\n2 Door\n10 1\n20 1
                  0 LINE\n8 0\n10 1\n20 1\n11 2\n21 1
                  0 LINE\n8 0\n62 0\n10 1\n20 1\n11 1\n21 2
                  0 ENDBLK";
    let tables = "0 LAYER\n2 Walls\n70 0\n62 1";
    let d = dxf::read(&file(tables, blocks, "0 INSERT\n8 WALLS\n62 3\n2 DOOR\n10 10\n20 20\n41 2\n42 2\n50 90"), ON).unwrap();
    let l = lines(&d);
    assert!(close(l[0].0, [10.0, 20.0]) && close(l[0].1, [10.0, 22.0]), "scaled and turned about its base: {l:?}");
    assert_eq!(d.items[0].colour[0], 255, "layer 0 in a block is the insert's layer, red");
    assert_eq!(d.items[1].colour[1], 255, "by block: the insert's own colour, green");
}

#[test]
fn an_insert_can_be_rows_and_columns() {
    let blocks = "0 BLOCK\n2 B\n10 0\n20 0\n0 LINE\n10 0\n20 0\n11 1\n21 0\n0 ENDBLK";
    let d = dxf::read(&file("", blocks, "0 INSERT\n2 B\n10 0\n20 0\n41 2\n70 3\n71 2\n44 10\n45 20"), ON).unwrap();
    let l = lines(&d);
    assert_eq!(l.len(), 6);
    assert!(l.iter().any(|l| close(l.0, [20.0, 20.0]) && close(l.1, [22.0, 20.0])), "{l:?}");
}

#[test]
fn what_is_off_frozen_or_invisible_is_not_drawn() {
    let tables = "0 LAYER\n2 Off\n62 -3\n0 LAYER\n2 Frozen\n70 1\n62 3\n0 LAYER\n2 On\n62 3";
    let line = |more: &str| format!("0 LINE\n{more}\n10 0\n20 0\n11 5\n21 5\n");
    let all = line("8 Off") + &line("8 FROZEN") + &line("8 On\n60 1") + &line("8 On\n67 1") + &line("8 On");
    assert_eq!(dxf::read(&file(tables, "", &all), ON).unwrap().items.len(), 1);
    // (only a printed sheet has something on it: that is shown)
    assert_eq!(dxf::read(&file(tables, "", &line("8 On\n67 1")), ON).unwrap().items.len(), 1);
    assert!(dxf::read(&file(tables, "", &line("8 Off")), ON).is_none());
}

/// A block on a layer that is off still shows what it has on other layers; on a frozen one it shows nothing.
#[test]
fn a_block_on_a_layer_that_is_off_shows_its_other_layers() {
    let tables = "0 LAYER\n2 Off\n62 -3\n0 LAYER\n2 Frozen\n70 1\n62 3\n0 LAYER\n2 On\n62 3";
    let line = |layer: &str, x: i32| format!("0 LINE\n8 {layer}\n10 {x}\n20 0\n11 {x}\n21 5\n");
    let blocks = format!("0 BLOCK\n2 B\n{}{}{}0 ENDBLK", line("0", 1), line("On", 2), line("Off", 3));
    let read = |on: &str| dxf::read(&file(tables, &blocks, &format!("0 INSERT\n8 {on}\n2 B")), ON);
    let places = |d: Drawing| lines(&d).iter().map(|l| l.0[0]).collect::<Vec<_>>();
    assert_eq!(places(read("On").unwrap()), [1.0, 2.0]);
    assert_eq!(places(read("Off").unwrap()), [2.0]);
    assert!(read("Frozen").is_none());
}

/// A mirrored block's entities say that they are seen from behind (extrusion 0, 0, -1).
#[test]
fn an_entity_seen_from_behind_is_mirrored() {
    let d = entities("0 LINE\n10 0\n20 0\n11 1\n21 1\n0 CIRCLE\n10 5\n20 3\n40 1\n210 0\n220 0\n230 -1");
    let Shape::Arc(a) = &d.items[1].shape else { panic!() };
    assert!(close(a.centre, [-5.0, 3.0]));
}

#[test]
fn a_hatch_with_a_hole_is_filled_around_it() {
    let square = |a: i32, b: i32| format!("92 2\n72 0\n73 1\n93 4\n10 {a}\n20 {a}\n10 {b}\n20 {a}\n10 {b}\n20 {b}\n10 {a}\n20 {b}\n97 0\n");
    let d = entities(&format!("0 HATCH\n10 0\n20 0\n2 SOLID\n70 1\n71 0\n91 2\n{}{}75 0\n76 1\n98 1\n10 5\n20 5", square(0, 100), square(30, 70)));
    let b = paint(&d, 300);
    assert!(drawn(&d, &b, [15.0, 50.0]) && !drawn(&d, &b, [50.0, 50.0]));
}

/// An outline of edges: a line and half a circle.
#[test]
fn a_hatch_of_edges_is_closed_by_its_arc() {
    let d = entities("0 HATCH\n70 1\n91 1\n92 1\n93 2\n72 1\n10 0\n20 0\n11 10\n21 0\n72 2\n10 5\n20 0\n40 5\n50 0\n51 180\n73 1\n97 0\n75 0");
    let b = paint(&d, 300);
    assert!(drawn(&d, &b, [5.0, 2.5]) && !drawn(&d, &b, [0.3, 4.7]));
}

#[test]
fn old_polylines_and_meshes_are_read() {
    let v = |x: i32, y: i32, more: &str| format!("0 VERTEX\n10 {x}\n20 {y}\n{more}\n");
    let d = entities(&format!("0 POLYLINE\n66 1\n70 1\n{}{}{}0 SEQEND\n0 LINE\n10 0\n20 0\n11 1\n21 1", v(0, 0, ""), v(9, 0, ""), v(9, 9, "")));
    let Shape::Path(p) = &d.items[0].shape else { panic!() };
    assert_eq!((p.len(), d.items.len()), (4, 2));
    // a polyface: one face, its third edge hidden
    let corners = v(0, 0, "70 192") + &v(9, 0, "70 192") + &v(9, 9, "70 192");
    let d = entities(&format!("0 POLYLINE\n70 64\n{corners}0 VERTEX\n70 128\n10 0\n20 0\n71 1\n72 2\n73 -3\n0 SEQEND"));
    assert_eq!(lines(&d), [([0.0, 0.0], [9.0, 0.0]), ([9.0, 0.0], [9.0, 9.0])]);
    // a net of 2 × 2
    let d = entities(&format!("0 POLYLINE\n70 16\n71 2\n72 2\n{}{}{}{}0 SEQEND", v(0, 0, "70 64"), v(1, 0, "70 64"), v(0, 1, "70 64"), v(1, 1, "70 64")));
    assert_eq!(d.items.len(), 4);
}

#[test]
fn a_callout_has_its_words_and_its_lines() {
    let callout = |kind: u8| {
        entities(&format!(
            "0 MULTILEADER\n300 CONTEXT_DATA{{\n40 1\n10 30\n20 20\n41 4\n304 Steel\\PS355\n12 32\n22 22\n13 1\n23 0\n43 0\n171 1\n\
             302 LEADER{{\n290 1\n291 1\n10 20\n20 20\n11 1\n21 0\n40 8\n304 LEADER_LINE{{\n10 0\n20 0\n91 0\n305 }}\n\
             304 LEADER_LINE{{\n10 0\n20 9\n305 }}\n303 }}\n301 }}\n170 {kind}\n10 1\n20 1\n"
        ))
    };
    let d = callout(1);
    assert!(matches!(&d.items[0].shape, Shape::Text(t) if t.lines == ["Steel", "S355"] && t.at == [32.0, 22.0] && t.up == [0.0, 4.0]));
    let paths: Vec<_> = d.items.iter().filter_map(|i| if let Shape::Path(p) = &i.shape { Some(p.clone()) } else { None }).collect();
    assert_eq!(paths, [[[0.0, 0.0], [20.0, 20.0], [28.0, 20.0]], [[0.0, 9.0], [20.0, 20.0], [28.0, 20.0]]]);
    // (one without lines)
    assert_eq!(callout(0).items.len(), 1);
}

#[test]
fn words_lose_their_formatting() {
    let w = words::Words { encoding: encoding_rs::UTF_8 };
    assert_eq!(w.line("%%c50 %%p0.1 45%%d \\U+00B2 100%%% %%uçizgi".as_bytes()), "Ø50 ±0.1 45° ² 100% çizgi");
    let text = r"{\fArial|b0|i0;\H2.5x;Kat pl\U+0061nı}\PA\~B \S1^2; \{x\} \C1;kırmızı";
    assert_eq!(w.lines(text.as_bytes()), ["Kat planı", "A B 1/2 {x} kırmızı"]);
    assert_eq!(w.lines("%%C12 %%p0.1\\P50% 100%% ç%%".as_bytes()), ["Ø12 ±0.1", "50% 100%% ç%%"]);
    assert_eq!(w.line(b"45%%176 %%2160 %%17 90%%127 %%1292.5"), "45° Ø0 7 90° Ø2.5");
    assert_eq!(w.line(b"%%"), "");
    assert_eq!(w.lines(br"\"), [""]);
    assert_eq!(words::encoding(b"AC1015", b"ANSI_1254").name(), "windows-1254");
    assert_eq!(words::encoding(b"AC1032", b"ANSI_1254").name(), "UTF-8");
}

#[test]
fn text_is_drawn_at_its_place() {
    let d = entities("0 LINE\n10 0\n20 0\n11 100\n21 0\n0 TEXT\n10 10\n20 10\n40 10\n1 HHH\n0 MTEXT\n10 10\n20 60\n40 10\n71 1\n41 25\n1 HH HH");
    let b = paint(&d, 800);
    // the first letter's left stem
    let stem = |y: f64| (0..12).any(|i| drawn(&d, &b, [10.0 + i as f64 * 0.25, y]));
    assert!(stem(15.0) && !stem(24.0));
    assert!(stem(55.0) && stem(38.0) && !stem(46.0), "broken into two lines where it is too long");
}

#[test]
fn text_is_as_wide_and_turned_as_the_file_says() {
    let text = |e: &str| {
        let d = dxf::read(&file("0 STYLE\n2 Narrow\n41 0.5", "", e), ON).unwrap();
        d.items.iter().find_map(|i| if let Shape::Text(t) = &i.shape { Some((**t).clone()) } else { None }).unwrap()
    };
    let t = text("0 MTEXT\n10 5\n20 5\n40 10\n41 20\n1 HH\n7 NARROW");
    assert!(t.along == [5.0, 0.0] && t.up == [0.0, 10.0] && t.wrap == 4.0);
    // the second object in a text (its columns) has a place where the text itself has a direction
    let t = text("0 MTEXT\n10 5\n20 5\n40 10\n41 20\n1 HH\n101 Embedded Object\n10 1\n20 0\n11 5\n21 5\n40 99");
    assert!(t.along == [10.0, 0.0] && t.up == [0.0, 10.0]);
    // the spaces a line was broken at do not push it away from the right edge
    let d = entities("0 LINE\n10 0\n20 0\n11 100\n21 0\n0 MTEXT\n10 90\n20 60\n40 10\n71 3\n41 40\n1 HH      HH");
    let b = paint(&d, 800);
    assert!((0..12).any(|i| drawn(&d, &b, [87.0 + i as f64 * 0.25, 55.0])));
    // between two points: as high as its width makes it (aligned), or as high as it was (fit)
    let tall = |kind: u8| {
        let d = entities(&format!("0 LINE\n10 0\n20 0\n11 100\n21 0\n0 TEXT\n10 10\n20 10\n40 40\n1 HHHHHHHHHH\n72 {kind}\n11 90\n21 10"));
        let b = paint(&d, 800);
        (0..12).any(|i| drawn(&d, &b, [10.0 + i as f64 * 0.25, 40.0]))
    };
    assert!(!tall(3) && tall(5));
}

/// The part painted for a zoomed window is that part of the whole, and turned with it.
#[test]
fn a_part_is_the_same_place_enlarged() {
    let d = entities("0 LINE\n10 0\n20 0\n11 100\n21 0\n0 LINE\n10 0\n20 0\n11 0\n21 100\n0 LINE\n10 80\n20 90\n11 90\n21 90");
    let count = |part, quarters| d.draw(part, quarters, 200, 200, ON).unwrap().data.chunks_exact(4).filter(|p| p[2] > 100).count();
    // the short line is at the top right; a turn to the right brings it to the bottom right
    assert!(count([0.6, 0.0, 1.0, 0.4], 0) > 20 && count([0.2, 0.2, 0.6, 0.6], 0) == 0);
    assert!(count([0.6, 0.6, 1.0, 1.0], 1) > 20 && count([0.0, 0.6, 0.4, 1.0], 2) > 20 && count([0.0, 0.0, 0.4, 0.4], 3) > 20);
}

/// The groups of a text file in the binary form, its codes of two bytes or of one.
fn binary(text: &[u8], wide: bool) -> Vec<u8> {
    let mut out = b"AutoCAD Binary DXF\r\n\x1a\0".to_vec();
    let mut r = reader::Reader::new(text);
    while let Some(g) = r.next() {
        if wide { out.extend((g.code as i16).to_le_bytes()) } else { out.push(g.code as u8) }
        match g.code {
            0..=9 => out.extend(g.text().iter().chain(b"\0")),
            10..=59 => out.extend(g.number().to_le_bytes()),
            60..=79 => out.extend((g.whole() as i16).to_le_bytes()),
            c => panic!("{c}"),
        }
    }
    out
}

#[test]
fn a_binary_file_is_the_same_drawing() {
    let text = file("0 LAYER\n2 A\n62 5", "", "0 LINE\n8 A\n10 1.5\n20 2\n11 100\n21 -7\n0 CIRCLE\n10 3\n20 4\n40 5");
    let picture = |b: &[u8]| paint(&dxf::read(b, ON).unwrap(), 300).data;
    for wide in [true, false] {
        let binary = binary(&text, wide);
        assert!(sniff("dxf", &binary));
        assert_eq!(picture(&binary), picture(&text));
    }
}

#[test]
fn a_drawing_is_told_from_a_text() {
    assert!(sniff("dxf", b"  0\r\nSECTION\r\n") && sniff("dxf", b"999\nmade by hand\n0\nSECTION\n"));
    assert!(!sniff("dxf", b"hello\nworld\n") && !sniff("dxf", b"") && !sniff("txt", b"0\nSECTION\n"));
}

/// Blocks in blocks in blocks: 100 lines of text that ask for 10^16 lines.
#[test]
fn blocks_without_end_come_to_an_end() {
    let mut blocks = String::from("0 BLOCK\n2 B0\n0 LINE\n10 0\n20 0\n11 1\n21 1\n0 ENDBLK\n");
    for i in 1..=16 {
        blocks += &format!("0 BLOCK\n2 B{i}\n0 INSERT\n2 B{}\n70 100\n71 100\n44 1\n45 1\n0 ENDBLK\n", i - 1);
    }
    // and one that holds itself
    blocks += "0 BLOCK\n2 SELF\n0 INSERT\n2 SELF\n70 30000\n71 30000\n0 ENDBLK\n";
    let began = std::time::Instant::now();
    assert!(dxf::read(&file("", &blocks, "0 INSERT\n2 B16"), ON).is_none_or(|d| d.items.len() <= 2_000_000));
    assert!(dxf::read(&file("", &blocks, "0 INSERT\n2 SELF"), ON).is_none());
    assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
}

/// Small files that ask for much: copies of what is hidden, a text of nothing but line breaks, a hatch of nothing but arcs.
#[test]
fn a_small_file_cannot_ask_for_much() {
    let began = std::time::Instant::now();
    let hidden = "0 LINE\n8 Off\n".repeat(1000);
    let blocks = format!("0 BLOCK\n2 B\n{hidden}0 ENDBLK");
    let all = "0 INSERT\n2 B\n70 1000\n71 1000\n0 LINE\n8 0\n11 1";
    assert!(dxf::read(&file("0 LAYER\n2 Off\n62 -7", &blocks, all), ON).is_none(), "the line comes after the most there may be");

    let d = entities(&format!("0 MTEXT\n40 1\n1 a{}", "\\P".repeat(1_000_000)));
    let Shape::Text(t) = &d.items[0].shape else { panic!() };
    assert!(t.lines.len() <= words::WORDS_MAX);
    paint(&d, 400);
    d.draw([0.0, 0.0, 1e-5, 1e-5], 0, 400, 400, ON).unwrap();

    let d = entities(&format!("0 HATCH\n91 1\n92 1\n93 1\n{}97 0\n75 0", "72 2\n40 9\n".repeat(200_000)));
    let Shape::Fill(rings, _) = &d.items[0].shape else { panic!() };
    assert!(rings.iter().map(Vec::len).sum::<usize>() < 2_200_000);
    assert!(began.elapsed().as_secs() < 30, "{:?}", began.elapsed());
}

#[test]
fn a_drawing_nobody_looks_at_any_more_is_let_go_of() {
    let bytes = file("", "", "0 LINE\n10 0\n20 0\n11 9\n21 9");
    assert!(dxf::read(&bytes, &|| true).is_none());
    let d = dxf::read(&bytes, ON).unwrap();
    assert!(d.draw([0.0, 0.0, 1.0, 1.0], 0, 50, 50, &|| true).is_none());
    // (a number too large to be a place takes nothing else with it)
    let d = entities("0 LINE\n10 1e308\n41 1\n11 9\n0 LINE\n10 0\n11 9\n21 9");
    assert_eq!(d.items.len(), 1);
}

/// One of everything, for the tests that damage it.
fn sample() -> Vec<u8> {
    let tables = "0 LAYER\n2 A\n70 0\n62 1\n0 LAYER\n2 B\n62 -7\n420 255";
    let blocks = "0 BLOCK\n2 D\n10 1\n20 1\n0 LINE\n8 0\n10 1\n20 1\n11 2\n21 5\n0 INSERT\n2 E\n10 3\n20 3\n0 ENDBLK
                  0 BLOCK\n2 E\n0 CIRCLE\n10 0\n20 0\n40 3\n0 ENDBLK";
    file(
        tables,
        blocks,
        "0 LINE\n8 A\n10 0\n20 0\n11 90\n21 40
         0 ARC\n10 5\n20 5\n40 9\n50 300\n51 40\n210 0\n220 0.6\n230 0.8
         0 ELLIPSE\n10 40\n20 20\n11 10\n21 5\n40 0.5\n41 0\n42 4
         0 LWPOLYLINE\n90 3\n70 1\n10 0\n20 0\n42 0.4\n10 9\n20 1\n42 -2\n10 9\n20 20
         0 POLYLINE\n70 16\n71 2\n72 2\n0 VERTEX\n10 1\n20 1\n0 VERTEX\n10 2\n20 1\n0 VERTEX\n10 1\n20 2\n0 VERTEX\n10 2\n20 2\n0 SEQEND
         0 SPLINE\n71 2\n40 0\n40 0\n40 0\n40 1\n40 2\n40 2\n40 2\n10 0\n20 0\n41 1\n10 5\n20 9\n41 2\n10 9\n20 9\n41 1\n10 20\n20 0\n41 1
         0 HATCH\n70 1\n91 2\n92 2\n72 1\n73 1\n93 3\n10 1\n20 1\n42 1\n10 9\n20 1\n10 5\n20 9\n97 0\n92 1\n93 2\n72 3\n10 5\n20 5\n11 3\n21 0\n40 0.5\n50 0\n51 200\n73 0
         72 4\n94 2\n73 0\n74 0\n95 6\n96 3\n40 0\n40 0\n40 0\n40 1\n40 1\n40 1\n10 1\n20 1\n10 5\n20 9\n10 9\n20 1\n97 0\n97 0\n75 0\n76 1
         0 SOLID\n10 0\n20 0\n11 5\n21 0\n12 0\n22 5\n13 5\n23 5
         0 3DFACE\n10 0\n20 0\n11 5\n21 0\n12 5\n22 5\n13 0\n23 5\n70 2
         0 TEXT\n10 1\n20 1\n40 5\n1 Kapı %%c80\n72 5\n11 40\n21 10
         0 MTEXT\n10 1\n20 60\n40 4\n41 20\n71 5\n1 {\\fArial;Bir iki} \\S1/2; üç\\Pdört
         0 INSERT\n8 A\n2 D\n10 30\n20 30\n41 2\n42 -1\n50 30\n70 2\n71 2\n44 9\n45 9
         0 MULTILEADER\n300 CONTEXT_DATA{\n41 4\n304 Bir\\Piki\n12 32\n22 22\n13 1\n23 0\n43 9\n171 2\n302 LEADER{\n291 1\n10 20\n20 20\n11 1\n21 0\n40 8
         304 LEADER_LINE{\n10 0\n20 0\n305 }\n303 }\n301 }\n170 1
         0 DIMENSION\n2 E",
    )
}

fn try_all(bytes: &[u8]) {
    let _ = sniff("dxf", bytes);
    if let Some(d) = dxf::read(bytes, ON) {
        let (w, h) = d.pixels(96);
        let _ = d.draw([0.0, 0.0, 1.0, 1.0], 0, w, h, ON);
        let _ = d.draw([0.5, 0.5, 0.50001, 0.50001], 1, 64, 64, ON);
        let _ = d.facts();
    }
}

#[test]
fn a_file_cut_short_anywhere_does_no_harm() {
    let whole = sample();
    assert!(dxf::read(&whole, ON).unwrap().items.len() > 20);
    for n in (0..whole.len()).step_by(3) {
        try_all(&whole[..n]);
    }
}

/// A release build ends on a panic, so damaged files are tried by the thousand: bytes changed, numbers made huge, lines taken out.
#[test]
fn a_damaged_file_does_no_harm() {
    let whole = String::from_utf8(sample()).unwrap();
    let lines: Vec<&str> = whole.lines().collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let odd = ["1e308", "-1e308", "NaN", "inf", "-1", "0", "9999999999999999999", "1e-300", "32767", "-32768", "", "\\U+", "%%", "SELF", "4294967296", "1e14"];
    for round in 0..3000 {
        let mut damaged: Vec<&str> = lines.clone();
        for _ in 0..1 + random(6) {
            let at = random(damaged.len());
            match random(4) {
                0 => drop(damaged.remove(at)),
                1 => damaged.swap(at, 40),
                _ => damaged[at] = odd[random(odd.len())],
            }
        }
        let mut bytes = damaged.join("\n").into_bytes();
        if round % 3 == 0 {
            let at = random(bytes.len());
            bytes[at] = random(256) as u8;
        }
        try_all(&bytes);
    }
    // no DXF at all, in both kinds
    for start in [b"0\nSECTION\n2\nENTITIES\n".as_slice(), b"AutoCAD Binary DXF\r\n\x1a\0\0\0SECTION\0"] {
        for _ in 0..300 {
            let mut bytes = start.to_vec();
            bytes.extend((0..random(3000)).map(|_| random(256) as u8));
            try_all(&bytes);
        }
    }
}

/// Issue 1848. What cannot be drawn gives nothing, and the file keeps its icon.
#[test]
fn a_drawing_has_a_thumbnail_and_a_text_named_like_one_has_none() {
    let dir = std::env::temp_dir().join(format!("rf-cad-thumb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (plan, text, large) = (dir.join("Plan.DXF"), dir.join("notes.dxf"), dir.join("large.dxf"));
    std::fs::write(&plan, sample()).unwrap();
    let b = crate::thumbs::own_picture_here(&plan, 64).unwrap();
    assert_eq!((b.width.max(b.height), b.data[3]), (64, 255));
    std::fs::write(&text, "nothing drawn here").unwrap();
    assert!(crate::thumbs::own_picture_here(&text, 64).is_none());
    // (a drawing with nothing but empty space after it, past the limit)
    std::fs::write(&large, sample()).unwrap();
    std::fs::File::options().write(true).open(&large).unwrap().set_len(super::THUMBNAIL_FILE_MAX + 1).unwrap();
    assert!(crate::thumbs::own_picture_here(&large, 64).is_none());
    std::fs::remove_dir_all(&dir).unwrap();
}
