use super::decode::*;
use super::*;

/// Makes a code of `bits` (a message with its modes), the way decode.rs takes it apart.
fn made(version: usize, level: usize, mask: u8, bits: &str) -> Grid {
    let size = version * 4 + 17;
    let places = path(version);
    let words = places.len() / 8;
    let lengths = block_lengths(version, level, words);
    let room: usize = lengths.iter().sum();
    let mut bits = bits.to_string();
    assert!(bits.len() <= room * 8, "{} bits for {} words", bits.len(), room);
    bits.push_str(&"0".repeat((room * 8 - bits.len()).min(4)));
    while bits.len() % 8 != 0 {
        bits.push('0');
    }
    let mut data: Vec<u8> = bits.as_bytes().chunks(8).map(|b| b.iter().fold(0, |w, &c| w << 1 | (c - b'0'))).collect();
    let mut pad = [0xEC, 0x11].into_iter().cycle();
    data.resize_with(room, || pad.next().unwrap());
    // the error correction of each block: the rest of a division
    let f = Field::new();
    let ec = EC_WORDS[level][version - 1] as usize;
    let mut generator = vec![1u8];
    for i in 0..ec {
        let mut next = generator.clone();
        next.push(0);
        for (j, &g) in generator.iter().enumerate() {
            next[j + 1] ^= f.mul(g, f.pow2(i));
        }
        generator = next;
    }
    let mut from = 0;
    let blocks: Vec<(Vec<u8>, Vec<u8>)> = lengths
        .iter()
        .map(|&n| {
            let block = data[from..from + n].to_vec();
            from += n;
            let mut rest = block.clone();
            rest.resize(n + ec, 0);
            for i in 0..n {
                let by = rest[i];
                for (j, &g) in generator.iter().enumerate() {
                    rest[i + j] ^= f.mul(g, by);
                }
            }
            (block, rest[n..].to_vec())
        })
        .collect();
    let mut all = Vec::new();
    for i in 0..*lengths.last().unwrap() {
        all.extend(blocks.iter().filter_map(|b| b.0.get(i)));
    }
    for i in 0..ec {
        all.extend(blocks.iter().map(|b| b.1[i]));
    }
    let mut dark = vec![false; size * size];
    // the squares, the dotted lines, the small squares
    for (cx, cy) in [(3, 3), (size as isize - 4, 3), (3, size as isize - 4)] {
        for y in 0..size as isize {
            for x in 0..size as isize {
                let ring = (x - cx).abs().max((y - cy).abs());
                if ring <= 3 {
                    dark[(y * size as isize + x) as usize] = ring != 2;
                }
            }
        }
    }
    for i in 8..size - 8 {
        dark[6 * size + i] = i % 2 == 0;
        dark[i * size + 6] = i % 2 == 0;
    }
    let middles = alignment(version);
    for (i, &my) in middles.iter().enumerate() {
        for (j, &mx) in middles.iter().enumerate() {
            let last = middles.len() - 1;
            if [(0, 0), (0, last), (last, 0)].contains(&(i, j)) {
                continue;
            }
            for y in my - 2..=my + 2 {
                for x in mx - 2..=mx + 2 {
                    dark[y * size + x] = x.abs_diff(mx).max(y.abs_diff(my)) != 1;
                }
            }
        }
    }
    let format = format_bits(level, mask);
    for copy in format_places(size) {
        for (i, (x, y)) in copy.into_iter().enumerate() {
            dark[y * size + x] = format >> i & 1 == 1;
        }
    }
    dark[(size - 8) * size + 8] = true;
    for (i, &(x, y)) in places.iter().enumerate() {
        let bit = all.get(i / 8).is_some_and(|w: &u8| w >> (7 - i % 8) & 1 == 1);
        dark[y * size + x] = bit != is_masked(mask, x, y);
    }
    Grid { size, dark }
}

fn bytes_mode(version: usize, text: &[u8]) -> String {
    let count = if version > 9 { 16 } else { 8 };
    let mut bits = format!("0100{:0count$b}", text.len());
    text.iter().for_each(|b| bits.push_str(&format!("{b:08b}")));
    bits
}

/// The code drawn on a picture: `module` px each, turned by `turn` degrees, dark and light as given.
fn drawn(grid: &Grid, module: f32, turn: f32, dark: u8, light: u8) -> Bgra {
    let half = grid.size as f32 * module / 2.0;
    let side = ((half + 4.0 * module) * 2.0 * 1.45).ceil() as u32;
    let (sin, cos) = turn.to_radians().sin_cos();
    let mut data = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            // (four places of the pixel: the edges come out grey, as on a screen)
            let mut sum = 0u32;
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let (dx, dy) = (x as f32 + ox - side as f32 / 2.0, y as f32 + oy - side as f32 / 2.0);
                let (u, v) = ((dx * cos + dy * sin + half) / module, (dy * cos - dx * sin + half) / module);
                let inside = u >= 0.0 && v >= 0.0 && u < grid.size as f32 && v < grid.size as f32;
                sum += u32::from(if inside && grid.at(u as usize, v as usize) { dark } else { light });
            }
            let s = (sum / 4) as u8;
            data.extend([s, s, s, 255]);
        }
    }
    Bgra { width: side, height: side, data }
}

/// The room of a version, from its size alone.
fn words_of(version: usize) -> usize {
    let v = version;
    let mut n = (16 * v + 128) * v + 64;
    if v >= 2 {
        let a = v / 7 + 2;
        n -= (25 * a - 10) * a - 55;
        if v >= 7 {
            n -= 36;
        }
    }
    n / 8
}

#[test]
fn the_tables_fit_the_size_of_every_version() {
    for v in 1..=40 {
        assert_eq!(path(v).len() / 8, words_of(v), "version {v}");
        for level in 0..4 {
            let n: usize = block_lengths(v, level, words_of(v)).iter().sum();
            assert_eq!(n + BLOCKS[level][v - 1] as usize * EC_WORDS[level][v - 1] as usize, words_of(v), "version {v} level {level}");
        }
    }
    assert_eq!([alignment(1), alignment(2), alignment(7), alignment(32)], [vec![], vec![6, 18], vec![6, 22, 38], vec![6, 34, 60, 86, 112, 138]]);
    // (from the standard's own list)
    assert_eq!([format_bits(1, 0), format_bits(0, 0), format_bits(3, 7)], [0x5412, 0x77C4, 0x083B]);
}

#[test]
fn every_version_and_level_comes_back_from_its_grid() {
    for v in 1..=40 {
        for level in 0..4 {
            let room: usize = block_lengths(v, level, words_of(v)).iter().sum();
            let text: String = "https://example.com/a?b=1&".chars().cycle().take(room - 3).collect();
            let grid = made(v, level, ((v + level) % 8) as u8, &bytes_mode(v, text.as_bytes()));
            assert_eq!(super::decode::text(&grid).as_deref(), Some(text.as_str()), "version {v} level {level}");
        }
    }
}

#[test]
fn a_damaged_code_is_put_right_and_a_ruined_one_is_nothing() {
    let text = "WIFI:S:home;T:WPA;P:secret;;";
    let grid = made(4, 3, 2, &bytes_mode(4, text.as_bytes()));
    let mut hurt = grid.clone();
    // (a logo over the middle)
    for y in 13..20 {
        for x in 13..20 {
            hurt.dark[y * grid.size + x] = false;
        }
    }
    assert_eq!(super::decode::text(&hurt).as_deref(), Some(text));
    let mut ruined = grid.clone();
    for (i, d) in ruined.dark.iter_mut().enumerate() {
        *d = i * 7 % 3 == 0;
    }
    assert_eq!(super::decode::text(&ruined), None);
    assert_eq!(super::decode::text(&Grid { size: 20, dark: vec![false; 400] }), None);
    assert_eq!(super::decode::text(&Grid { size: 3, dark: vec![false; 9] }), None);
}

#[test]
fn numbers_signs_and_letters_of_other_languages() {
    let read = |bits: &str| super::decode::text(&made(3, 1, 5, bits));
    assert_eq!(read(&format!("0001{:010b}{:010b}{:010b}{:04b}", 7, 12, 345, 6)).as_deref(), Some("0123456"));
    // "AC-42", the standard's example
    assert_eq!(read(&format!("0010{:09b}{:011b}{:011b}{:06b}", 5, 10 * 45 + 12, 41 * 45 + 4, 2)).as_deref(), Some("AC-42"));
    assert_eq!(read(&bytes_mode(3, "مرحبا 你好".as_bytes())).as_deref(), Some("مرحبا 你好"));
    assert_eq!(read(&bytes_mode(3, b"caf\xE9")).as_deref(), Some("café"), "Western letters");
    // Shift-JIS 935F and E4AA, the standard's example
    assert_eq!(read(&format!("1000{:08b}{:013b}{:013b}", 2, 0xD9F, 0x1AAA)).as_deref(), Some("点茗"));
    // two parts, the first says that its letters are UTF-8
    assert_eq!(read(&format!("0111{:08b}{}0001{:010b}{:07b}", 26, bytes_mode(3, "é".as_bytes()), 2, 42)).as_deref(), Some("é42"));
    // a letter cut in two by the parts
    assert_eq!(read(&format!("{}{}", bytes_mode(3, b"\xC3"), bytes_mode(3, b"\xA9"))).as_deref(), Some("é"));
    assert_eq!(read("").as_deref(), Some(""));
}

#[test]
fn codes_are_found_at_every_size_and_turn() {
    let text = "https://github.com/";
    for (v, module, turn, dark, light) in [
        (2, 2.0, 0.0, 0, 255),
        (2, 3.0, 0.0, 0, 255),
        (2, 3.4, 0.0, 30, 220),
        (2, 6.0, 90.0, 0, 255),
        (2, 6.0, 180.0, 0, 255),
        (2, 5.0, 12.0, 0, 255),
        (2, 7.0, 45.0, 0, 255),
        (2, 6.0, 0.0, 255, 20),
        (1, 9.0, 0.0, 0, 255),
        (1, 6.8, 45.0, 0, 255),
        (1, 6.2, 32.0, 0, 255),
        (7, 4.0, 0.0, 0, 255),
        (7, 5.0, -8.0, 0, 255),
        (15, 3.0, 0.0, 0, 255),
        (25, 3.0, 0.0, 0, 255),
        (40, 3.0, 0.0, 0, 255),
    ] {
        let img = drawn(&made(v, if v == 1 { 0 } else { 1 }, 3, &bytes_mode(v, &text.as_bytes()[..if v == 1 { 17 } else { 19 }])), module, turn, dark, light);
        let codes = read(&img);
        assert_eq!(codes.len(), 1, "version {v}, {module} px, {turn} degrees, {dark} on {light}");
        assert!(text.starts_with(&codes[0].text) && codes[0].text.len() >= 17);
        let c = &codes[0];
        assert!((c.x + c.w / 2.0 - img.width as f32 / 2.0).abs() < 2.0 * module && (c.y + c.h / 2.0 - img.height as f32 / 2.0).abs() < 2.0 * module);
    }
}

#[test]
fn two_codes_and_none() {
    let (a, b) = (drawn(&made(2, 1, 1, &bytes_mode(2, b"first")), 4.0, 0.0, 0, 255), drawn(&made(2, 1, 6, &bytes_mode(2, b"second")), 4.0, 0.0, 0, 255));
    let mut both = Bgra { width: a.width, height: a.height + b.height, data: a.data.clone() };
    both.data.extend(&b.data);
    assert_eq!(read(&both).iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    for empty in [Bgra { width: 100, height: 100, data: vec![200; 40000] }, Bgra { width: 1, height: 1, data: vec![0; 4] }, Bgra { width: 0, height: 0, data: vec![] }, Bgra { width: 50, height: 50, data: vec![0; 3] }] {
        assert!(read(&empty).is_empty());
    }
    // stripes and noise
    let noise = |f: fn(u32) -> bool| Bgra { width: 300, height: 300, data: (0..90000).flat_map(|i| if f(i) { [0, 0, 0, 255] } else { [255; 4] }).collect() };
    assert!(read(&noise(|i| i % 300 / 4 % 2 == 0)).is_empty());
    assert!(read(&noise(|i| i.wrapping_mul(2654435761) >> 13 & 1 == 0)).is_empty());
}

/// A photo from the side: the far edge is smaller.
#[test]
fn a_code_seen_from_the_side() {
    let flat = drawn(&made(3, 1, 4, &bytes_mode(3, b"seen from the side")), 8.0, 0.0, 0, 255);
    let (w, h) = (flat.width as usize, flat.height as usize);
    let mut data = vec![255u8; w * h * 4];
    for y in 0..h {
        // from 88 % wide at the top to all of it at the bottom
        let wide = 0.88 + 0.12 * y as f32 / h as f32;
        for x in 0..w {
            let from = (x as f32 - w as f32 / 2.0) / wide + w as f32 / 2.0;
            if from >= 0.0 && (from as usize) < w {
                let i = (y * w + from as usize) * 4;
                data[(y * w + x) * 4..][..4].copy_from_slice(&flat.data[i..i + 4]);
            }
        }
    }
    let codes = read(&Bgra { width: w as u32, height: h as u32, data });
    assert_eq!(codes.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["seen from the side"]);
}

/// Codes made by others (Wikipedia's examples of the versions 1, 2, 3, 4, 5 and 10): row by row, one bit for each module, in base64.
#[test]
fn codes_made_by_other_programs() {
    let samples = [
        (21, "/jP8FFBuort1FdurrsFRB/qv4AAAJ/Xw79J2yorhKZ4zwIBmi/v3MFlguiWN0PAusY8E1Q/jJoA="),
        (25, "/pm/wU6Qbr+rt0VF26Oi7BVFB/qq/gFfADqnc4JA0ojck+McoDErtbwgLSKr4I9oNcCOyP+AbEf/h+pwQDE7qH/l1hFW66WLBA6R/nqfgA=="),
        (29, "/gJb/BWkUG6k9rt1RVXbr3kuwW0xB/qqr+AKOAAn593wjVZMSZuyQtPzP5+17LTo93mj/jLatjjimNfUN5sAyCO/iFQiAo1Grbmh/YBGDEf63KtwWlkZukPfndLhBq66vz8Ey4+P4JhcgA=="),
        (29, "/lGb/BMpUG6JNrt1DoXboWouwWVxB/qqr+AZ6wBiZstDZ1JaxLgiSwNCP4/uCPVusVkkCBHlo5rH2MJX6xlJ5TJ/t6Q6Svd8rvrJ/QBh5G/4/CuwTKsaunZfldIyra6j228FlFCP55jcgA=="),
        (33, "/heSP8EF4xBur6NLt13utdui2prsEYutB/qqqv4AzhcAG08Chh5ty64Iw+Dvug3G5cj6g99L55iqlv7qQQliYgdViylRrLLhzR3Cs4tTaLITHt4yp5CGZazY0kvWNJtySDfW3gKD+oBTKcU/unPq0EizMduvbt+N1Zoutuntdz8ETRHv/hutyAA="),
        (57, "/mrQjaavP8FtydrZKJBun0Pd0fPLt0i9Et5vJdunEsP6zZLsFWYLG1FxB/qqqqqqqv4BYXnGgW8AD3YDPl+fsXCj91JHBBtOo2pdgjeJEDAnnjbRJBVlF4P3uCyayLXd0TjNk0joCMwlOQYCQ1FMDW26wsk8JcRvfDojzyslNqrKtqkO85elWgZrgpAUvkGixeWOsGudBUCKzahipni0PI2tvmyxxOgS9Le5ex/KHKEjvYSUQ7af2kPb5mAPw0+/wxk/nGoasYepDqqkzYqkxt+lEW/8Qb7WxPgPG+wiYU/pYlcpii8R+XvWw/h4/GR8qV46lBoO7VEZQjurlkKbxm4twPcN2LuuQZ1q6oUCl8yTbLwrFSJ52IU03fR1t+mtYmSyNjAseYbwmTYWnNLhFAGgLACQbzJFtr6nDUeWPvJZTqgFzdmgJp/Blkkxpmvw7HlNA3JqA6r/fsoQ/YBFrvHDOsX/oTDKgwwrkFJ7NHI/8UupvOPrLp+906LKgyRJTukvCFX7+jkE8N3UTVNl/gjVLP/gVYA="),
    ];
    let mut read_as = Vec::new();
    for (size, code) in samples {
        let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bits: Vec<bool> = code.bytes().filter_map(|c| letters.iter().position(|&l| l == c)).flat_map(|v| (0..6).rev().map(move |i| v >> i & 1 == 1)).collect();
        let grid = Grid { size, dark: bits[..size * size].to_vec() };
        let codes = read(&drawn(&grid, 4.0, 0.0, 0, 255));
        assert_eq!(codes.len(), 1, "{size} modules: {:?}", super::decode::text(&grid));
        read_as.push(codes[0].text.clone());
    }
    let big = "VERSION 10 QR CODE, UP TO 174 CHAR AT H LEVEL, WITH 57X57 MODULES AND PLENTY OF ERROR CORRECTION TO GO AROUND.  NOTE THAT THERE ARE ADDITIONAL TRACKING BOXES";
    assert_eq!(read_as, ["Ver1", "Version 2", "Version 3 QR Code", "http://en.m.wikipedia.org", "Version 4 QR Code, up to 50 char", big]);
}
