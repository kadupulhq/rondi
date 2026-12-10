use super::*;

/// Builds the tables of a minimal TrueType face written for these tests:
/// family `family`, 1000 units per em, ascent 800 and descent 200, and
/// three glyphs: an empty `.notdef`, a 500-unit square for `0` and an
/// empty space, each advancing 500 units.
fn tables(family: &str, weight: u16, italic: bool) -> Vec<([u8; 4], Vec<u8>)> {
    fn u16s(values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }
    let mut head = u16s(&[1, 0, 1, 0, 0, 0, 0x5F0F, 0x3CF5, 0, 1000]);
    head.extend([0; 16]); // created, modified
    head.extend(u16s(&[0, 0, 500, 500, 0, 8, 2, 0, 0]));
    let mut hhea = u16s(&[1, 0, 800, (-200_i16) as u16, 0, 500, 0, 0, 500, 1, 0, 0]);
    hhea.extend([0; 8]);
    hhea.extend(u16s(&[0, 3]));
    let mut maxp = u16s(&[1, 0, 3, 4, 1, 0, 0, 1]);
    maxp.extend([0; 16]);
    let hmtx = u16s(&[500, 0, 500, 0, 500, 0]);
    let mut cmap = u16s(&[0, 1, 3, 10, 0, 12]);
    cmap.extend(u16s(&[12, 0, 0, 40, 0, 0, 0, 2]));
    cmap.extend(u16s(&[0, 0x20, 0, 0x20, 0, 2, 0, 0x30, 0, 0x30, 0, 1]));
    // One contour of four on-curve points, coordinates as 16-bit deltas.
    let mut square = u16s(&[1, 0, 0, 500, 500, 3, 0]);
    square.extend([1; 4]);
    square.extend(u16s(&[0, 500, 0, (-500_i16) as u16]));
    square.extend(u16s(&[0, 0, 500, 0]));
    let glyf = square.clone();
    let loca = u16s(&[0, 0, (square.len() / 2) as u16, (square.len() / 2) as u16]);
    let names = [(1_u16, family), (2, "Regular")];
    let encoded: Vec<Vec<u8>> = names
        .iter()
        .map(|(_, text)| text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        .collect();
    let mut name = u16s(&[0, names.len() as u16, 6 + 12 * names.len() as u16]);
    let mut at = 0;
    for ((id, _), bytes) in names.iter().zip(&encoded) {
        name.extend(u16s(&[3, 1, 0x409, *id, bytes.len() as u16, at]));
        at += bytes.len() as u16;
    }
    name.extend(encoded.concat());
    let mut os2 = u16s(&[0, 300, weight, 5, 0]);
    os2.extend([0; 52]);
    os2.extend(u16s(&[if italic { 1 } else { 0x40 }, 0x20, 0x30]));
    os2.extend(u16s(&[800, (-200_i16) as u16, 0, 800, 200]));
    vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
    ]
}

/// A face's offset table and tables, written as if it started at `base`
/// in its file.
fn face_bytes(tables: &[([u8; 4], Vec<u8>)], base: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(0x0001_0000_u32.to_be_bytes());
    out.extend((tables.len() as u16).to_be_bytes());
    out.extend([0; 6]);
    let mut at = base + 12 + 16 * tables.len();
    let mut bodies = Vec::new();
    for (tag, body) in tables {
        out.extend(tag);
        out.extend(0_u32.to_be_bytes());
        out.extend((at as u32).to_be_bytes());
        out.extend((body.len() as u32).to_be_bytes());
        let mut padded = body.clone();
        padded.resize(body.len().next_multiple_of(4), 0);
        at += padded.len();
        bodies.extend(padded);
    }
    out.extend(bodies);
    out
}

fn sample_font() -> Vec<u8> {
    face_bytes(&tables("Rondi Test", 400, false), 0)
}

/// A collection of the given faces.
fn collection(faces: &[Vec<([u8; 4], Vec<u8>)>]) -> Vec<u8> {
    let mut out = b"ttcf".to_vec();
    out.extend(0x0001_0000_u32.to_be_bytes());
    out.extend((faces.len() as u32).to_be_bytes());
    let mut at = 12 + 4 * faces.len();
    let mut bodies = Vec::new();
    for face in faces {
        out.extend((at as u32).to_be_bytes());
        let bytes = face_bytes(face, at);
        at += bytes.len();
        bodies.extend(bytes);
    }
    out.extend(bodies);
    out
}

#[test]
fn a_valid_face_measures_and_draws() {
    let face = Face::from_bytes(sample_font(), 0).unwrap();
    assert!(!face.is_builtin());
    // 500 of 1000 units at 12 points (16.67 px per em) is 8 px; the
    // built-in face would give 10.
    assert_eq!(face.advances_text("00 0", 12.0), vec![8.0; 4]);
    assert_eq!(face.advance(12.0), 8.0);
    assert_eq!(face.width_text("0\t0", 12.0, 32.0, 0.0), 40.0);
    // 800 and 200 units are 13.3 and 3.3 px, each rounded up.
    assert_eq!(face.ascent(12.0), 14.0);
    assert_eq!(face.descent(12.0), 4.0);
    let square = face.outline('0', 12.0).unwrap();
    assert_eq!(square.len(), 5, "{square:?}");
    assert_eq!(square[0], Segment::MoveTo(0.0, -0.0));
    assert!(matches!(square[2], Segment::LineTo(x, y)
        if (x - 25.0 / 3.0).abs() < 1e-9 && (y + 25.0 / 3.0).abs() < 1e-9));
    assert_eq!(square[4], Segment::Close);
    assert_eq!(face.outline(' ', 12.0), Some(Vec::new()));
    // A character the face lacks is left to the caller's fallback.
    assert_eq!(face.outline('x', 12.0), None);
}

#[test]
fn the_builtin_face_has_the_published_metrics() {
    let face = Face::builtin();
    // (size, advance, height) read from graphv legend coordinates (GR-60).
    for (size, step, height) in [
        (1.0, 1.0, 3.0),
        (4.25, 4.0, 8.0),
        (8.0, 7.0, 14.0),
        (9.25, 8.0, 16.0),
        (40.0, 33.0, 66.0),
    ] {
        assert_eq!(face.advance(size), step, "advance at {size}");
        assert_eq!(face.line_height(size), height, "height at {size}");
    }
    assert_eq!(face.advances_text("café", 8.0), vec![7.0; 4]);
    assert_eq!(face.outline('A', 8.0), None);
}

/// Whether `path` and every directory from `root` down to it pass the
/// search's trust rule, without following links.
fn trusted_path(root: &str, path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        // The search opens every component without following links, and
        // checks ownership and mode from the root down.
        std::path::Path::new(path).ancestors().all(|ancestor| {
            std::fs::symlink_metadata(ancestor).is_ok_and(|meta| {
                !meta.file_type().is_symlink()
                    && (!ancestor.starts_with(root) || file::trusted(meta.mode(), meta.uid()))
            })
        })
    }
    #[cfg(not(unix))]
    {
        let _ = (root, path);
        false
    }
}

/// What the default-face search saw, for a failure message.
fn search_report(stock: &str) -> String {
    let mut report = format!(
        "default face loaded: {}, failed since: {:?}\n",
        default_face().loaded.is_some(),
        default_face()
            .loaded
            .as_ref()
            .map(|loaded| loaded.failed.load(Ordering::Relaxed))
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let found = discover::default_face_file();
        report += &format!("search found: {found:?}\n");
        if let Some((path, index)) = &found {
            report += &format!(
                "loading it: {:?}\n",
                Face::load_file(path, *index).map(|_| ())
            );
        }
        report += &format!(
            "loading {stock}: {:?}\n",
            Face::load_file(std::path::Path::new(stock), 0).map(|_| ())
        );
        let roots: &[&str] = if cfg!(target_os = "macos") {
            &["/System/Library/Fonts"]
        } else {
            &["/usr/share/fonts", "/usr/local/share/fonts"]
        };
        for root in roots {
            let mut search = discover::Search::default();
            let mut files = Vec::new();
            search.walk(std::path::Path::new(root), &mut files);
            report += &format!(
                "{root}: {} entries, {} candidate files\n",
                search.entries,
                files.len()
            );
        }
        let mut path = std::path::PathBuf::new();
        for component in std::path::Path::new(stock).components() {
            path.push(component);
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    // The owner is left out: account ids do not belong in
                    // test output, and the mode explains the usual cause.
                    report += &format!(
                        "{}: mode {:o} link {}\n",
                        path.display(),
                        meta.mode(),
                        meta.file_type().is_symlink()
                    )
                }
                Err(error) => report += &format!("{}: {error}\n", path.display()),
            }
        }
    }
    report
}

#[test]
fn the_default_face_keeps_the_published_metrics() {
    // DejaVu Sans Mono and Menlo carry the metrics GR-60 was fitted to, so
    // finding either changes no measurement. Where the stock file is
    // installed and passes the search's trust rule (the Linux oracle
    // images, macOS) the face must be found. Some hosts, such as GitHub's
    // Ubuntu runners, make the font tree writable by everyone; the search
    // refuses it there by design and the built-in face is used.
    let face = default_face();
    let (root, stock) = if cfg!(target_os = "macos") {
        ("/System/Library/Fonts", "/System/Library/Fonts/Menlo.ttc")
    } else {
        (
            "/usr/share/fonts",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        )
    };
    if std::path::Path::new(stock).is_file() && trusted_path(root, stock) {
        assert!(
            !face.is_builtin(),
            "{stock} is installed but not used\n{}",
            search_report(stock)
        );
    }
    let builtin = Face::builtin();
    let mut size = 1.0;
    while size <= 40.0 {
        assert_eq!(
            face.advance(size),
            builtin.advance(size),
            "advance at {size}"
        );
        assert_eq!(face.ascent(size), builtin.ascent(size), "ascent at {size}");
        assert_eq!(
            face.descent(size),
            builtin.descent(size),
            "descent at {size}"
        );
        size += 0.25;
    }
    let text = "Hlxgo café 0123\t<&>";
    assert_eq!(
        face.advances_text(text, 8.0),
        builtin.advances_text(text, 8.0)
    );
}

#[test]
fn bad_magic_is_refused_before_parsing() {
    for data in [
        Vec::new(),
        b"tru".to_vec(),
        b"%!PS-AdobeFont-1.0: Test".to_vec(),
        b"%!FontType1-1.0: Test".to_vec(),
        // A bare CFF header.
        vec![1, 0, 4, 1, 0, 1, 1, 1],
        b"wOFF\0\x01\0\0".to_vec(),
        b"OTTX".to_vec(),
    ] {
        assert!(
            matches!(
                Face::from_bytes(data.clone(), 0),
                Err(FontError::UnknownFormat)
            ),
            "{data:?}"
        );
    }
}

#[test]
fn truncated_and_garbage_fonts_fail_without_panicking() {
    let font = sample_font();
    for len in 0..font.len() {
        if let Ok(face) = Face::from_bytes(font[..len].to_vec(), 0) {
            // Whatever parsed must still measure and draw within limits.
            let _ = face.advances_text("00", 8.0);
            let _ = face.outline('0', 8.0);
        }
    }
    let mut garbage = 0x0001_0000_u32.to_be_bytes().to_vec();
    garbage.extend((0..4096_u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8));
    assert!(matches!(
        Face::from_bytes(garbage, 0),
        Err(FontError::Unusable)
    ));
}

#[test]
fn corrupt_tables_fail_or_degrade_without_panicking() {
    let mut font = sample_font();
    // Point the glyph data at the end of the file.
    let glyf = font.windows(4).position(|tag| tag == b"glyf").unwrap();
    font[glyf + 8..glyf + 12].copy_from_slice(&(u32::MAX - 4).to_be_bytes());
    if let Ok(face) = Face::from_bytes(font, 0) {
        assert_eq!(face.outline('0', 8.0).unwrap_or_default().len(), 0);
        assert_eq!(face.advances_text("0", 12.0).len(), 1);
    }
}

#[test]
fn collections_are_bounded_by_their_size_and_the_face_cap() {
    // A 16-byte file claiming four billion faces holds room for one
    // offset, so it is counted as one face, and that face is not there.
    let mut claim = b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec();
    claim.extend(1000_u32.to_be_bytes());
    assert_eq!(file::face_count(&claim, claim.len() as u64).unwrap(), 1);
    assert!(matches!(
        Face::from_bytes(claim.clone(), 0),
        Err(FontError::UnknownFormat)
    ));
    assert!(matches!(
        Face::from_bytes(claim, 7),
        Err(FontError::NoSuchFace)
    ));
    let mut wide = b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec();
    wide.resize(12 + 4 * 1000, 0);
    assert_eq!(
        file::face_count(&wide, wide.len() as u64).unwrap(),
        MAX_COLLECTION_FACES
    );
    assert!(matches!(
        Face::from_bytes(wide, MAX_COLLECTION_FACES),
        Err(FontError::NoSuchFace)
    ));
    let pair = collection(&[
        tables("Rondi Test", 700, false),
        tables("Rondi Test", 400, false),
    ]);
    assert!(Face::from_bytes(pair.clone(), 1).is_ok());
    assert!(matches!(
        Face::from_bytes(pair, 2),
        Err(FontError::NoSuchFace)
    ));
}

#[test]
fn oversized_data_is_refused() {
    let data = vec![0_u8; MAX_FILE_BYTES as usize + 1];
    assert!(matches!(
        Face::from_bytes(data, 0),
        Err(FontError::TooLarge)
    ));
}

#[test]
fn long_text_is_not_shaped() {
    let face = Face::from_bytes(sample_font(), 0).unwrap();
    let long = "0".repeat(MAX_SHAPED_CHARS + 1);
    // Measured with the built-in face: 10 px at 12 points, not the
    // face's 8.
    let advances = face.advances_text(&long, 12.0);
    assert_eq!(advances.len(), MAX_SHAPED_CHARS + 1);
    assert!(
        advances
            .iter()
            .all(|&advance| advance == Face::builtin().advance(12.0))
    );
    let short = "0".repeat(MAX_SHAPED_CHARS);
    assert!(
        face.advances_text(&short, 12.0)
            .iter()
            .all(|&advance| advance == 8.0)
    );
}

#[cfg(unix)]
mod files {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn files_are_read_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let path = root.join("RondiTest.ttf");
        std::fs::write(&path, sample_font()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Face::load_file(&path, 0).is_ok());
        let link = root.join("link.ttf");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Face::load_file(&link, 0).is_err());
        std::fs::create_dir(root.join("real")).unwrap();
        std::fs::write(root.join("real/f.ttf"), sample_font()).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("dir")).unwrap();
        assert!(Face::load_file(&root.join("dir/f.ttf"), 0).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(
            Face::load_file(&path, 0),
            Err(FontError::Untrusted)
        ));
    }

    #[test]
    fn the_search_finds_the_regular_face_and_skips_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let write = |name: &str, data: Vec<u8>| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, data).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        };
        for directory in ["", "a", "a/b", "links", "bold"] {
            let path = root.join(directory);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        write(
            "a/RondiTest-Bold.ttf",
            face_bytes(&tables("Rondi Test", 700, false), 0),
        );
        write(
            "a/b/other.ttc",
            collection(&[
                tables("Rondi Test", 400, true),
                tables("Rondi Test", 400, false),
            ]),
        );
        write("a/notes.txt", b"not a font".to_vec());
        write(
            "bold/RondiTest-Bold.ttf",
            face_bytes(&tables("Rondi Test", 700, false), 0),
        );
        std::os::unix::fs::symlink(root.join("a"), root.join("links/a")).unwrap();
        let found = discover::find("rondi test", &[&root]).unwrap();
        assert_eq!(found, (root.join("a/b/other.ttc"), 1));
        assert!(Face::load_file(&found.0, found.1).is_ok());
        // With only a bold face, that is the nearest.
        assert_eq!(
            discover::find("Rondi Test", &[&root.join("bold")]),
            Some((root.join("bold/RondiTest-Bold.ttf"), 0))
        );
        assert_eq!(discover::find("No Such Font", &[&root]), None);
        // A directory others can write is not searched, so the regular face
        // under it is not found.
        std::fs::set_permissions(root.join("a"), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(
            discover::find("Rondi Test", &[&root]),
            Some((root.join("bold/RondiTest-Bold.ttf"), 0))
        );
    }
}

/// `tables` with the line metrics in `hhea` replaced.
fn with_line(ascender: i16, descender: i16) -> Vec<u8> {
    let mut tables = tables("Rondi Test", 400, false);
    let hhea = &mut tables.iter_mut().find(|(tag, _)| tag == b"hhea").unwrap().1;
    hhea[4..6].copy_from_slice(&ascender.to_be_bytes());
    hhea[6..8].copy_from_slice(&descender.to_be_bytes());
    face_bytes(&tables, 0)
}

#[test]
fn line_metrics_must_be_sensible() {
    assert!(Face::from_bytes(with_line(800, -200), 0).is_ok());
    // An empty hhea line falls back to the OS/2 typographic line.
    let fallback = Face::from_bytes(with_line(0, 0), 0).unwrap();
    assert_eq!((fallback.ascent(12.0), fallback.descent(12.0)), (14.0, 4.0));
    // Lines taller than four ems are refused. (The parser already clamps
    // an ascender below the baseline to 0.)
    for (ascender, descender) in [(32767, -200), (800, -4001)] {
        assert!(
            matches!(
                Face::from_bytes(with_line(ascender, descender), 0),
                Err(FontError::Unusable)
            ),
            "{ascender} {descender}"
        );
    }
}

#[test]
fn invisible_and_merged_characters_are_not_drawn() {
    let face = Face::from_bytes(sample_font(), 0).unwrap();
    let shaped = face.shape_own("0\u{200b}0\u{301} 0", 12.0);
    let drawn: Vec<bool> = shaped.iter().map(|shaped| shaped.drawn).collect();
    let advances: Vec<f64> = shaped.iter().map(|shaped| shaped.advance).collect();
    assert_eq!(drawn, [true, false, true, false, true, true], "{shaped:?}");
    assert_eq!(advances[1], 0.0);
    assert_eq!(advances[3], 0.0);
    assert!(advances.iter().all(|advance| advance.is_sign_positive()));
    // A character shaped into one glyph the face has carries that glyph,
    // which draws as the character does; a missing one carries none.
    let ids = |shaped: &Shaped| {
        shaped
            .glyphs
            .iter()
            .map(|glyph| glyph.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&shaped[0]), [1]);
    assert_eq!(face.glyph_outline(1, 12.0), face.outline('0', 12.0));
    // A base with two marks the face lacks keeps all three glyphs in the
    // base's cluster; the marks get none of their own.
    let marked = face.shape_own("0\u{301}\u{302}", 12.0);
    assert_eq!(marked[0].glyphs.len(), 3, "{marked:?}");
    assert!(marked[1].glyphs.is_empty() && marked[2].glyphs.is_empty());
    assert_eq!(
        marked[0].glyphs[0],
        PlacedGlyph {
            id: 1,
            x: 0.0,
            y: 0.0
        }
    );
    // The built-in face places no glyphs of its own.
    assert!(Face::builtin().shape_text("0", 12.0)[0].glyphs.is_empty());
    // The built-in face draws every character.
    assert!(
        Face::builtin()
            .shape_text("0\u{200b}", 12.0)
            .iter()
            .all(|shaped| shaped.drawn)
    );
}

#[cfg(unix)]
#[test]
fn the_search_reads_names_from_font_data() {
    assert_eq!(
        search_faces(&sample_font()),
        vec![(0, vec!["Rondi Test".to_owned()], 400, false)]
    );
    let pair = collection(&[
        tables("Rondi Test", 700, false),
        tables("Rondi Test", 400, true),
    ]);
    let faces = search_faces(&pair);
    assert_eq!(faces.len(), 2);
    assert_eq!((faces[1].2, faces[1].3), (400, true));
    assert!(search_faces(b"ttcf\0\x01\0\0\xff\xff\xff\xff").is_empty());
}

#[cfg(unix)]
#[test]
fn the_search_keeps_a_few_names_per_face() {
    let names: Vec<String> = (0..40).map(|number| format!("Family {number}")).collect();
    let encoded: Vec<Vec<u8>> = names
        .iter()
        .map(|text| text.encode_utf16().flat_map(u16::to_be_bytes).collect())
        .collect();
    let u16s = |values: &[u16]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    };
    let mut name = u16s(&[0, names.len() as u16, 6 + 12 * names.len() as u16]);
    let mut at = 0;
    for bytes in &encoded {
        name.extend(u16s(&[3, 1, 0x409, 1, bytes.len() as u16, at]));
        at += bytes.len() as u16;
    }
    name.extend(encoded.concat());
    let mut tables = tables("Rondi Test", 400, false);
    tables.last_mut().unwrap().1 = name;
    let faces = search_faces(&face_bytes(&tables, 0));
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].1, names[..32]);
}

#[test]
fn synthetic_styles_change_the_outline_only() {
    let plain = Face::from_bytes(sample_font(), 0).unwrap();
    let styled = |slant, embolden| Face {
        synthetic: Synthetic { slant, embolden },
        ..plain.clone()
    };
    // SV-131: a point moves right by its height times the slant, so the
    // square's top right corner, 25/3 px up, moves from 25/3 to 10.
    let slanted = styled(0.2, false);
    assert_eq!(slanted.synthetic_slant(), 0.2);
    assert_ne!(slanted, plain);
    let outline = slanted.outline('0', 12.0).unwrap();
    assert_eq!(outline.len(), 5);
    assert_eq!(outline[0], Segment::MoveTo(0.0, -0.0));
    assert!(matches!(outline[2], Segment::LineTo(x, y)
        if (x - 10.0).abs() < 1e-9 && (y + 25.0 / 3.0).abs() < 1e-9));
    // An emboldened outline adds a copy 1/25 of the size in pixels right
    // and up: 2/3 px at 12 points.
    let bold = styled(0.0, true);
    assert!(bold.emboldened());
    let outline = bold.outline('0', 12.0).unwrap();
    assert_eq!(outline.len(), 10);
    assert_eq!(outline[..5], plain.outline('0', 12.0).unwrap()[..]);
    assert!(matches!(outline[5], Segment::MoveTo(x, y)
        if (x - 2.0 / 3.0).abs() < 1e-9 && (y + 2.0 / 3.0).abs() < 1e-9));
    // Neither changes advances or vertical metrics.
    for face in [&slanted, &bold] {
        assert_eq!(face.advance(12.0), plain.advance(12.0));
        assert_eq!(face.ascent(12.0), plain.ascent(12.0));
        assert_eq!(face.descent(12.0), plain.descent(12.0));
    }
}

/// Run in a child process by `caught_font_panics_print_nothing`.
#[test]
fn panic_report_child() {
    if std::env::var_os("RONDI_FONT_PANIC_CHILD").is_none() {
        return;
    }
    assert_eq!(
        guarded(|| -> Option<()> { panic!("font-guard-marker") }),
        None
    );
    let loud = std::thread::spawn(|| panic!("unguarded-marker")).join();
    assert!(loud.is_err());
}

#[test]
fn caught_font_panics_print_nothing() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "font::tests::panic_report_child", "--nocapture"])
        .env("RONDI_FONT_PANIC_CHILD", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("font-guard-marker"), "{stderr}");
    // Panics outside the guard are still reported.
    assert!(stderr.contains("unguarded-marker"), "{stderr}");
}

#[test]
fn the_load_cache_stays_within_its_budget() {
    let data = sample_font();
    let size = data.len() as u64;
    let face = || Face::from_bytes(data.clone(), 0).ok();
    let key = |number: u32| (std::path::PathBuf::from(format!("/f{number}")), 0);
    // Room for two faces' files no text holds.
    let limits = |bytes, entries| Limits { bytes, entries };
    let mut cache = LoadCache::new(limits(2 * size, 8), limits(u64::MAX, usize::MAX));
    let loads = Cell::new(0);
    let get = |cache: &mut LoadCache, number: u32, size: u64| {
        cache.get_or_load(key(number), size, || {
            loads.set(loads.get() + 1);
            face()
        })
    };
    // Faces texts hold are kept and do not count: one graph gets every
    // face it names.
    let held: Vec<Face> = (0..5)
        .map(|number| get(&mut cache, number, size).unwrap())
        .collect();
    assert_eq!(loads.get(), 5);
    assert_eq!(cache.unheld_bytes(), 0);
    // A cached face is the same face, without another read.
    assert_eq!(get(&mut cache, 0, size).unwrap(), held[0]);
    assert_eq!(loads.get(), 5);
    // Faces of earlier graphs stay within the budget, also when a file is
    // larger than its size said.
    drop(held);
    for number in 5..200 {
        let reported = if number % 3 == 0 { 1 } else { size };
        assert!(get(&mut cache, number, reported).is_some());
        assert!(cache.unheld_bytes() <= 2 * size, "after {number}");
        assert!(cache.entries.len() <= 8);
    }
    // A finished graph's faces are trimmed by a later graph that only
    // finds its face cached.
    let mut reused = LoadCache::new(limits(2 * size, 8), limits(u64::MAX, usize::MAX));
    let graph: Vec<Face> = (0..5)
        .map(|number| get(&mut reused, number, size).unwrap())
        .collect();
    drop(graph);
    assert!(reused.unheld_bytes() > 2 * size);
    let again = get(&mut reused, 0, size).unwrap();
    assert_eq!(reused.entries.len(), 1);
    assert_eq!(reused.unheld_bytes(), 0);
    drop(again);
    // The entry cap holds on its own too.
    let mut few = LoadCache::new(limits(u64::MAX, 3), limits(u64::MAX, usize::MAX));
    for number in 0..50 {
        few.get_or_load(key(number), 0, || None);
        assert!(few.entries.len() <= 3);
    }
    // A file that fails to load is read once while it stays cached.
    let mut failing = LoadCache::new(limits(2 * size, 8), limits(u64::MAX, usize::MAX));
    let failures = Cell::new(0);
    for _ in 0..10 {
        let got = failing.get_or_load((std::path::PathBuf::from("/bad"), 0), 10, || {
            failures.set(failures.get() + 1);
            None
        });
        assert!(got.is_none());
    }
    assert_eq!(failures.get(), 1);
}

#[test]
fn held_faces_stay_within_the_hard_limit() {
    let data = sample_font();
    let size = data.len() as u64;
    let limits = |bytes, entries| Limits { bytes, entries };
    let load = || Face::from_bytes(data.clone(), 0).ok();
    // Room for three faces in all; none can be dropped while held.
    let mut cache = LoadCache::new(limits(size, 2), limits(3 * size, 5));
    let loads = Cell::new(0);
    let mut held = Vec::new();
    for number in 0..100_u32 {
        let face = cache.get_or_load(
            (std::path::PathBuf::from(format!("/f{number}")), 0),
            size,
            || {
                loads.set(loads.get() + 1);
                load()
            },
        );
        held.extend(face);
        assert!(cache.all_bytes() <= 3 * size, "after {number}");
        assert!(cache.entries.len() <= 5);
    }
    // Three are loaded and kept; the rest are refused without being read.
    assert_eq!(held.len(), 3);
    assert_eq!(loads.get(), 3);
    // A file larger than its size said is read, then refused when it does
    // not fit beside the faces held.
    drop(held);
    let mut tight = LoadCache::new(limits(size, 2), limits(size + size / 2, 5));
    let kept = tight.get_or_load(("/g".into(), 0), 1, load);
    assert!(kept.is_some());
    let reads = Cell::new(0);
    let grown = tight.get_or_load(("/h".into(), 0), 1, || {
        reads.set(reads.get() + 1);
        load()
    });
    assert!(grown.is_none());
    assert_eq!(reads.get(), 1);
    assert!(tight.all_bytes() <= size + size / 2);
    // The hard entry limit holds with held faces alone.
    let mut counted = LoadCache::new(limits(u64::MAX, 100), limits(u64::MAX, 3));
    let mut held = Vec::new();
    for number in 0..10_u32 {
        held.extend(counted.get_or_load((format!("/e{number}").into(), 0), 0, load));
        assert!(counted.entries.len() <= 3);
    }
    assert_eq!(held.len(), 3);
}

/// A character no face has.
const NOBODY: char = '\u{10FFFF}';

#[test]
fn faces_say_which_characters_they_have() {
    let face = Face::from_bytes(sample_font(), 0).unwrap();
    assert!(face.has_glyph('0') && face.has_glyph(' '));
    assert!(!face.has_glyph('a') && !face.has_glyph(NOBODY));
    assert!(!Face::builtin().has_glyph('0'));
}

#[test]
fn shaping_plans_take_each_character_from_its_source() {
    use fallback::Class::{Box, Other, Own, Zero};
    let sample = Face::from_bytes(sample_font(), 0).unwrap();
    // The built-in face has nothing, so `0` comes from the other face.
    let chars = ['0', NOBODY, '\u{200b}', '0'];
    let classes = [Other(0), Box, Zero, Own];
    let shaped =
        Face::builtin().shape_planned(&chars, &classes, std::slice::from_ref(&sample), 8.0);
    assert_eq!(shaped.len(), 4);
    assert_eq!(shaped[0].source, Source::Fallback(sample));
    // 500 of 1000 units at 8 points is 5.6 px, 6 whole.
    assert_eq!(shaped[0].advance, 6.0);
    assert!(shaped[0].drawn && !shaped[0].glyphs.is_empty());
    // Boxes are measured, not drawn; format characters are nothing.
    assert_eq!(shaped[1].source, Source::Box(NOBODY));
    assert_eq!((shaped[1].advance, shaped[1].drawn), (20.0, false));
    assert_eq!((shaped[2].advance, shaped[2].drawn), (0.0, false));
    assert_eq!(shaped[3].source, Source::Own);
    assert_eq!(shaped[3].advance, 7.0);
}

#[test]
fn lines_reach_as_far_as_their_boxes_and_other_faces() {
    let sample = Face::from_bytes(sample_font(), 0).unwrap();
    let sources = [
        Source::Own,
        Source::Box('\u{65e5}'),
        Source::Fallback(sample),
    ];
    let shaped: Vec<Shaped> = sources
        .into_iter()
        .map(|source| Shaped {
            advance: 1.0,
            drawn: true,
            glyphs: Vec::new(),
            source,
        })
        .collect();
    assert_eq!(reach(&shaped[..1], 8.0), Reach::default());
    // A line with a box reaches 14 px up and 5 down at 8 points.
    assert_eq!(
        reach(&shaped[..2], 8.0),
        Reach {
            ascent: 14.0,
            descent: 5.0
        }
    );
    // The sample face is 800 up and 200 down in 1000 units: 8.9 and 2.2 px
    // at 8 points, rounded up.
    let both = reach(&shaped, 8.0);
    assert_eq!((both.ascent, both.descent), (14.0, 5.0));
    assert_eq!(
        reach(&shaped[2..], 8.0),
        Reach {
            ascent: 9.0,
            descent: 3.0
        }
    );
}

#[test]
fn text_is_measured_as_lines() {
    let face = Face::builtin();
    // One cell is 7 px and a line 14 px at 8 points.
    assert_eq!(face.block("", 8.0, 0.0, 0.0), (0.0, 14.0));
    assert_eq!(face.block("AB", 8.0, 0.0, 0.0), (14.0, 14.0));
    assert_eq!(face.block("AB\nC", 8.0, 0.0, 0.0), (14.0, 28.0));
    assert_eq!(face.block("AB\nC\n", 8.0, 0.0, 0.0), (14.0, 42.0));
    assert_eq!(face.block("A\r\nBBB\u{2029}", 8.0, 0.0, 0.0), (21.0, 42.0));
    // Tabs stop within their own line.
    assert_eq!(face.block("A\tB\nC", 8.0, 56.0, 16.0), (63.0, 28.0));
}

#[test]
fn a_missing_character_is_a_box_where_the_model_applies() {
    let face = Face::from_bytes(sample_font(), 0).unwrap();
    let text = format!("00{NOBODY}0");
    let shaped = face.shape_text(&text, 8.0);
    assert_eq!(shaped.len(), 4);
    if FALLBACK_MODELLED {
        assert_eq!(shaped[2].source, Source::Box(NOBODY));
        assert_eq!(shaped[2].advance, 20.0);
        let (_, height) = face.block(&text, 8.0, 0.0, 0.0);
        // The face is 9 up and 3 down at 8 points; the box is taller.
        assert_eq!(height, 19.0);
    } else {
        assert!(shaped.iter().all(|one| one.source == Source::Own));
    }
    // Text the face has entirely is shaped as the face does.
    assert_eq!(face.shape_text("00 0", 8.0), face.shape_own("00 0", 8.0));
}

#[cfg(unix)]
#[test]
fn fallback_faces_are_tried_upright_and_regular_first() {
    use discover::{FaceInfo, FaceSlant};
    let face = |index, weight, slant| FaceInfo {
        index,
        families: vec!["Test".to_owned()],
        primary: Some("Test".to_owned()),
        weight,
        width: 5,
        slant,
    };
    let entry = |file, info| select::Entry { file, info };
    let files = vec![
        PathBuf::from("a-bold"),
        PathBuf::from("b"),
        PathBuf::from("c-italic"),
    ];
    let faces = vec![
        entry(0, face(0, 700, FaceSlant::Upright)),
        entry(2, face(0, 400, FaceSlant::Italic)),
        entry(1, face(1, 400, FaceSlant::Upright)),
        entry(1, face(0, 300, FaceSlant::Upright)),
    ];
    let index = select::Index::new(select::Platform::Linux, files, faces);
    let order = fallback_order(&index);
    let names: Vec<(&str, u32)> = order
        .iter()
        .map(|(path, face)| (path.to_str().unwrap(), *face))
        .collect();
    assert_eq!(names, [("b", 1), ("b", 0), ("a-bold", 0), ("c-italic", 0)]);
}

#[test]
fn a_face_is_heavy_from_a_weight_of_550() {
    use super::fallback::Covers;
    let heavy = |weight| {
        let bytes = face_bytes(&tables("Rondi Test", weight, false), 0);
        Face::from_bytes(bytes, 0).unwrap().heavy()
    };
    assert!(!heavy(400));
    assert!(!heavy(549));
    assert!(heavy(550));
    assert!(heavy(700));
    assert!(!Face::builtin().heavy());
}

#[test]
fn a_span_that_is_split_or_too_long_is_planned_part_by_part() {
    let face = Face::builtin();
    let short = vec!['a'; 8];
    let long = vec!['a'; MAX_PLANNED_CHARS + 1];
    assert!(matches!(
        face.plan_span(&short, Layout::Parts),
        SpanPlan::Whole(_)
    ));
    assert!(matches!(
        face.plan_span(&short, Layout::Spans),
        SpanPlan::PerPart
    ));
    assert!(matches!(
        face.plan_span(&long, Layout::Parts),
        SpanPlan::PerPart
    ));
}
