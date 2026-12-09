//! Choosing the face a font specification names (graph-svg.md SV-129 to
//! SV-132).
//!
//! The host's fonts are listed once per process by one walk of its font
//! directories, under the same trust rules and limits as the default-face
//! search ([`super::discover`]). Family names are then matched as the
//! reference does on each host, generic names and (on Linux) the stock
//! aliases are resolved, and the face nearest the requested slant, weight
//! and width is taken from the family, with a synthetic slant or
//! emboldening where the family has no such face.
//!
//! The rules were found by black-box runs of RRDtool 1.11.0 on its Debian
//! image and on macOS; the face choices of other systems' font
//! configurations are not modelled (graph-svg.md "Should Rondi read
//! fonts.conf?").

use std::collections::HashMap;
use std::path::PathBuf;

use super::discover::{FaceInfo, FaceSlant};
use super::spec::{Description, Slant};

/// Most faces the index keeps.
const MAX_FACES: usize = 20_000;
/// Most bytes of family names (and their keys) the index keeps; the stock
/// macOS fonts need about 100 KiB.
const MAX_NAME_BYTES: usize = 4 << 20;
/// The weight a specification without a weight asks for.
const REGULAR: u16 = 400;
/// The width a specification without a width asks for.
const NORMAL_WIDTH: u16 = 5;

/// Whose matching rules apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    Linux,
    MacOs,
}

impl Platform {
    pub(super) const HOST: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else {
        Self::Linux
    };

    /// A family name reduced for comparison.
    //
    // Compatibility: names match without regard to case on both hosts;
    // Linux also ignores white space (`DejaVuSansMono`).
    // Provenance: black-box compatibility test; graph-svg.md SV-129.
    fn key(self, name: &str) -> String {
        let lower = name.to_lowercase();
        match self {
            Self::MacOs => lower,
            Self::Linux => lower.chars().filter(|ch| !ch.is_whitespace()).collect(),
        }
    }

    /// The size of the synthetic slant: how far a point moves right per
    /// pixel of height above the baseline.
    //
    // Compatibility: fitted on the outline points of `Hlxgo`.
    // Provenance: black-box compatibility test; graph-svg.md SV-131.
    pub(super) fn synthetic_slant(self) -> f64 {
        match self {
            Self::Linux => 0.2,
            Self::MacOs => 0.25,
        }
    }

    /// The family names a generic name stands for, in order of preference.
    //
    // Compatibility: the generic names and the faces they select on the
    // reference hosts (DejaVu on Linux; Menlo, Helvetica, Times and Papyrus
    // on macOS). `cursive` is unknown on both, `mono`, `fantasy` and
    // `system-ui` on one. The families after DejaVu on Linux are for hosts
    // without it, whose font configuration was not probed.
    // Provenance: black-box compatibility test; graph-svg.md SV-129, SV-130.
    fn generic(self, key: &str) -> Option<&'static [&'static str]> {
        const MONO: &[&str] = &["DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono"];
        const SANS: &[&str] = &["DejaVu Sans", "Liberation Sans", "Noto Sans"];
        const SERIF: &[&str] = &["DejaVu Serif", "Liberation Serif", "Noto Serif"];
        match (self, key) {
            (Self::Linux, "monospace" | "mono") => Some(MONO),
            (Self::Linux, "sans" | "sans-serif") => Some(SANS),
            (Self::Linux, "serif") => Some(SERIF),
            (Self::MacOs, "monospace") => Some(&["Menlo"]),
            (Self::MacOs, "sans" | "sans-serif") => Some(&["Helvetica"]),
            (Self::MacOs, "serif") => Some(&["Times"]),
            (Self::MacOs, "fantasy") => Some(&["Papyrus"]),
            (Self::MacOs, "system-ui") => Some(&[".SF NS"]),
            _ => None,
        }
    }

    /// The generic name an unknown family stands in for on Linux, and how
    /// strongly (SV-130).
    //
    // Compatibility: `Bitstream Vera Sans Mono` selects monospace at its
    // place in the list, as an installed family would; the others apply
    // only when no entry is installed or generic, serif before sans and
    // sans before monospace whatever their order.
    // Provenance: black-box compatibility test; graph-svg.md SV-130.
    fn alias(self, key: &str) -> Option<Alias> {
        if self != Self::Linux {
            return None;
        }
        Some(match key {
            "bitstreamverasansmono" => Alias::Strong("monospace"),
            "times" => Alias::Weak(3, "serif"),
            "helvetica" | "arial" => Alias::Weak(2, "sans"),
            "courier" | "couriernew" | "liberationmono" => Alias::Weak(1, "monospace"),
            _ => return None,
        })
    }

    /// The family of a list of unknown names.
    //
    // Compatibility: DejaVu Sans on Linux, Helvetica on macOS; both are
    // the hosts' `sans`.
    // Provenance: black-box compatibility test; graph-svg.md SV-130.
    fn fallback(self) -> &'static str {
        "sans"
    }

    /// Whether a user may name this family. On macOS the hidden system
    /// families (names starting with a dot) and `Times` and `Courier` are
    /// unknown names, although the files are installed.
    //
    // Compatibility: see graph-svg.md SV-129 and unsettled 18.
    // Provenance: black-box compatibility test.
    fn nameable(self, key: &str) -> bool {
        match self {
            Self::Linux => true,
            Self::MacOs => !key.starts_with('.') && key != "times" && key != "courier",
        }
    }

    /// Whether a bold request in a family without a bold face thickens
    /// the regular outlines.
    //
    // Compatibility: Linux emboldens (`Monaco Bold`), macOS never does.
    // Provenance: black-box compatibility test; graph-svg.md SV-131.
    fn emboldens(self) -> bool {
        self == Self::Linux
    }
}

enum Alias {
    Strong(&'static str),
    Weak(u8, &'static str),
}

/// One face of the index.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    pub(super) file: usize,
    pub(super) info: FaceInfo,
}

/// The faces of the host, by family.
#[derive(Default)]
pub(super) struct Index {
    pub(super) files: Vec<PathBuf>,
    pub(super) faces: Vec<Entry>,
    platform: Option<Platform>,
    /// Faces per family key.
    families: HashMap<String, Vec<usize>>,
}

/// What a specification selects: a face of a file, and the synthetic
/// changes to draw it with.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) file: PathBuf,
    pub(super) index: u32,
    /// Synthetic slant (SV-131), 0 for none.
    pub(super) slant: f64,
    /// Whether the outlines are emboldened (SV-131).
    pub(super) embolden: bool,
}

impl Index {
    /// An index of `faces`, each with the number of its file in `files`.
    pub(super) fn new(platform: Platform, files: Vec<PathBuf>, faces: Vec<Entry>) -> Self {
        let mut families: HashMap<String, Vec<usize>> = HashMap::new();
        for (number, entry) in faces.iter().enumerate() {
            let names: Vec<&String> = match platform {
                Platform::Linux => entry.info.families.iter().collect(),
                // Compatibility: only the primary English family name.
                // Provenance: black-box compatibility test; SV-129.
                Platform::MacOs => entry.info.primary.iter().collect(),
            };
            let mut keys: Vec<String> = names.iter().map(|name| platform.key(name)).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                families.entry(key).or_default().push(number);
            }
        }
        Self {
            files,
            faces,
            platform: Some(platform),
            families,
        }
    }

    /// Lists the faces under `roots` with the search's limits.
    #[cfg(unix)]
    pub(super) fn scan(platform: Platform, roots: &[PathBuf]) -> Self {
        let mut search = super::discover::Search::default();
        let mut files = Vec::new();
        for root in roots {
            search.walk(root, &mut files);
        }
        files.sort();
        files.dedup();
        let mut faces = Vec::new();
        let mut name_bytes = 0_usize;
        'files: for (file, path) in files.iter().enumerate() {
            for info in search.faces(path) {
                // Each name is kept, and on Linux also its key, so a crafted
                // collection of many faces sharing one long name table is
                // bounded by the bytes it adds, not only by its face count.
                name_bytes = name_bytes.saturating_add(
                    2 * info.families.iter().map(String::len).sum::<usize>()
                        + info.primary.as_ref().map_or(0, String::len),
                );
                if faces.len() >= MAX_FACES || name_bytes > MAX_NAME_BYTES {
                    break 'files;
                }
                faces.push(Entry { file, info });
            }
            if search.spent() {
                break;
            }
        }
        Self::new(platform, files, faces)
    }

    fn platform(&self) -> Platform {
        self.platform.unwrap_or(Platform::HOST)
    }

    /// The faces of the family a user's name matches, if any.
    fn named(&self, name: &str) -> Option<&[usize]> {
        let key = self.platform().key(name);
        if !self.platform().nameable(&key) {
            return None;
        }
        self.family(&key)
    }

    fn family(&self, key: &str) -> Option<&[usize]> {
        self.families
            .get(key)
            .map(Vec::as_slice)
            .filter(|faces| !faces.is_empty())
    }

    /// The faces of the first family a generic name stands for that is
    /// installed.
    fn generic(&self, key: &str) -> Option<&[usize]> {
        let platform = self.platform();
        platform
            .generic(key)?
            .iter()
            .find_map(|family| self.family(&platform.key(family)))
    }

    /// The faces of the family a list of names selects (SV-130), or `None`
    /// when even the fallback family is missing.
    fn select_family(&self, families: &[String]) -> Option<&[usize]> {
        let platform = self.platform();
        // Compatibility: a specification without a family is serif.
        // Provenance: black-box compatibility test; graph-svg.md SV-128.
        if families.is_empty() {
            return self.generic("serif");
        }
        let mut weak: Option<(u8, &str)> = None;
        for family in families {
            let key = platform.key(family);
            if platform.generic(&key).is_some() {
                return self.generic(&key);
            }
            if let Some(faces) = self.named(family) {
                return Some(faces);
            }
            match platform.alias(&key) {
                Some(Alias::Strong(generic)) => return self.generic(generic),
                Some(Alias::Weak(rank, generic)) if weak.is_none_or(|(best, _)| rank > best) => {
                    weak = Some((rank, generic));
                }
                Some(Alias::Weak(..)) | None => {}
            }
        }
        match weak {
            Some((_, generic)) => self.generic(generic),
            None => self.generic(platform.fallback()),
        }
    }

    /// The face `description` selects, or `None` when no family of it,
    /// and no fallback, is installed.
    pub(super) fn choose(&self, description: &Description) -> Option<Choice> {
        let platform = self.platform();
        let faces = self.select_family(&description.families)?;
        let slant = description.slant.unwrap_or(Slant::Upright);
        let weight = description.weight.unwrap_or(REGULAR);
        let width = description.width.unwrap_or(NORMAL_WIDTH);
        let want_slanted = slant != Slant::Upright;
        // Compatibility: slant first (italic and oblique stand in for each
        // other), then the nearest weight, a tie going to the heavier face,
        // then the nearest width.
        // Provenance: black-box compatibility test; graph-svg.md SV-131
        // (families with many weights are unsettled 14).
        let score = |entry: &Entry| {
            let face = &entry.info;
            let kind = match (slant, face.slant) {
                (Slant::Italic, FaceSlant::Italic) | (Slant::Oblique, FaceSlant::Oblique) => 0,
                _ => 1,
            };
            (
                face.slant.slanted() != want_slanted,
                face.weight.abs_diff(weight),
                face.weight < weight,
                face.width.abs_diff(width),
                kind,
            )
        };
        let best = faces
            .iter()
            .map(|&number| &self.faces[number])
            .min_by_key(|entry| score(entry))?;
        let face = &best.info;
        Some(Choice {
            file: self.files.get(best.file)?.clone(),
            index: face.index,
            slant: if want_slanted && !face.slant.slanted() {
                platform.synthetic_slant()
            } else {
                0.0
            },
            // Compatibility: a bold request (Semi-Bold or heavier) drawn
            // with a face lighter than semi-bold is emboldened on Linux.
            // Provenance: black-box compatibility test; graph-svg.md SV-131.
            embolden: platform.emboldens() && weight >= 600 && face.weight < 600,
        })
    }
}

/// The directories the index walks on this host (graph-svg.md SV-129,
/// SV-132; "Should Rondi read fonts.conf?").
#[cfg(unix)]
pub(super) fn host_roots() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        let mut roots = vec![
            PathBuf::from("/System/Library/Fonts"),
            PathBuf::from("/Library/Fonts"),
        ];
        // Faces the user installed are found too.
        if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
            let home = PathBuf::from(home);
            if home.is_absolute() {
                roots.push(home.join("Library/Fonts"));
            }
        }
        roots
    } else {
        // The home font directories are left out: the reference found
        // faces there only in some runs (unsettled 15).
        vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(index: u32, names: &[&str], weight: u16, slant: FaceSlant) -> FaceInfo {
        FaceInfo {
            index,
            families: names.iter().map(|name| (*name).to_owned()).collect(),
            primary: names.first().map(|name| (*name).to_owned()),
            weight,
            width: 5,
            slant,
        }
    }

    /// The faces of the Debian oracle image, and some of macOS.
    fn index(platform: Platform) -> Index {
        use FaceSlant::*;
        let faces = [
            (
                "DejaVuSansMono.ttf",
                face(0, &["DejaVu Sans Mono"], 400, Upright),
            ),
            (
                "DejaVuSansMono-Bold.ttf",
                face(0, &["DejaVu Sans Mono"], 700, Upright),
            ),
            (
                "DejaVuSansMono-Oblique.ttf",
                face(0, &["DejaVu Sans Mono"], 400, Oblique),
            ),
            ("DejaVuSans.ttf", face(0, &["DejaVu Sans"], 400, Upright)),
            (
                "DejaVuSans-Bold.ttf",
                face(0, &["DejaVu Sans"], 700, Upright),
            ),
            ("DejaVuSerif.ttf", face(0, &["DejaVu Serif"], 400, Upright)),
            (
                "DejaVuSerif-Bold.ttf",
                face(0, &["DejaVu Serif"], 700, Upright),
            ),
            ("Helvetica.ttc", face(0, &["Helvetica"], 400, Upright)),
            ("Helvetica.ttc", face(1, &["Helvetica"], 700, Upright)),
            ("Helvetica.ttc", face(2, &["Helvetica"], 300, Upright)),
            ("Helvetica.ttc", face(3, &["Helvetica"], 400, Oblique)),
            ("Times.ttc", face(0, &["Times"], 400, Upright)),
            ("Menlo.ttc", face(0, &["Menlo"], 400, Upright)),
            (
                "Hiragino.ttc",
                face(
                    0,
                    &["Hiragino Sans", "Hiragino Sans W3", "ヒラギノ角ゴシック"],
                    300,
                    Upright,
                ),
            ),
            ("SFNS.ttf", face(0, &[".SF NS"], 400, Upright)),
            ("Monaco.ttf", face(0, &["Monaco"], 400, Upright)),
        ];
        // The DejaVu files are the Linux image's; the others are macOS's,
        // except Monaco and Hiragino, which the probes added on Linux.
        let faces: Vec<_> = faces
            .into_iter()
            .filter(|(file, _)| {
                platform == Platform::MacOs
                    || file.starts_with("DejaVu")
                    || file.starts_with("Monaco")
                    || file.starts_with("Hiragino")
            })
            .collect();
        let files = faces.iter().map(|(file, _)| PathBuf::from(file)).collect();
        let entries = faces
            .iter()
            .enumerate()
            .map(|(file, (_, info))| Entry {
                file,
                info: info.clone(),
            })
            .collect();
        Index::new(platform, files, entries)
    }

    fn chosen(platform: Platform, spec: &str) -> (String, u32, f64, bool) {
        let choice = index(platform)
            .choose(&Description::parse(spec))
            .unwrap_or_else(|| panic!("nothing for {spec:?}"));
        (
            choice.file.display().to_string(),
            choice.index,
            choice.slant,
            choice.embolden,
        )
    }

    fn file(platform: Platform, spec: &str) -> String {
        chosen(platform, spec).0
    }

    #[test]
    fn linux_names_ignore_case_and_spaces_and_match_every_name() {
        let linux = Platform::Linux;
        for spec in ["DejaVuSansMono", "DejaVu  Sans  Mono", "dejavu sans mono"] {
            assert_eq!(file(linux, spec), "DejaVuSansMono.ttf", "{spec}");
        }
        for spec in [
            "Hiragino Sans",
            "ヒラギノ角ゴシック",
            "hiraginosans",
            "Hiragino Sans W3",
        ] {
            assert_eq!(file(linux, spec), "Hiragino.ttc", "{spec}");
        }
        assert_eq!(file(linux, "monospace"), "DejaVuSansMono.ttf");
        assert_eq!(file(linux, "Mono"), "DejaVuSansMono.ttf");
        assert_eq!(file(linux, "sans-serif"), "DejaVuSans.ttf");
        assert_eq!(file(linux, "Serif"), "DejaVuSerif.ttf");
        assert_eq!(file(linux, "cursive"), "DejaVuSans.ttf");
        assert_eq!(file(linux, "DejaVuSansMono-Bold"), "DejaVuSans.ttf");
    }

    #[test]
    fn macos_names_count_spaces_and_match_the_primary_name_only() {
        let macos = Platform::MacOs;
        assert_eq!(file(macos, "hiragino sans"), "Hiragino.ttc");
        for spec in [
            "Hiragino Sans W3",
            "ヒラギノ角ゴシック",
            "HiraginoSans",
            ".SF NS",
        ] {
            assert_eq!(file(macos, spec), "Helvetica.ttc", "{spec}");
        }
        // Times is reached only through `serif`.
        assert_eq!(file(macos, "Times"), "Helvetica.ttc");
        assert_eq!(file(macos, "serif"), "Times.ttc");
        assert_eq!(file(macos, "Monospace"), "Menlo.ttc");
        assert_eq!(file(macos, "mono"), "Helvetica.ttc");
    }

    #[test]
    fn lists_take_the_first_installed_or_generic_entry() {
        let linux = Platform::Linux;
        let cases = [
            ("NoSuchFont,Serif", "DejaVuSerif.ttf"),
            ("Bitstream Vera Sans Mono,Serif", "DejaVuSansMono.ttf"),
            ("Mono,Serif", "DejaVuSansMono.ttf"),
            ("Serif,Mono", "DejaVuSerif.ttf"),
            ("Times,Monospace", "DejaVuSansMono.ttf"),
            ("Courier,Serif", "DejaVuSerif.ttf"),
            ("Courier,Times", "DejaVuSerif.ttf"),
            ("Times,Courier", "DejaVuSerif.ttf"),
            ("Arial,Times", "DejaVuSerif.ttf"),
            ("Courier,Arial", "DejaVuSans.ttf"),
            ("Helvetica,Courier", "DejaVuSans.ttf"),
            ("NoSuchFont,Courier", "DejaVuSansMono.ttf"),
            ("Times,DejaVu Sans", "DejaVuSans.ttf"),
            ("Monospace,Sans", "DejaVuSansMono.ttf"),
            ("Times New Roman,Monospace", "DejaVuSansMono.ttf"),
            ("Serif:Bold", "DejaVuSans.ttf"),
            (
                "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
                "DejaVuSans.ttf",
            ),
        ];
        for (spec, expected) in cases {
            assert_eq!(file(linux, spec), expected, "{spec}");
        }
        let macos = Platform::MacOs;
        assert_eq!(file(macos, "Courier,Times"), "Helvetica.ttc");
        assert_eq!(file(macos, "Monospace,Sans"), "Menlo.ttc");
        assert_eq!(file(macos, "NoSuchFont,Serif"), "Times.ttc");
    }

    #[test]
    fn specifications_without_a_family_are_serif() {
        assert_eq!(file(Platform::Linux, ""), "DejaVuSerif.ttf");
        assert_eq!(file(Platform::Linux, "12"), "DejaVuSerif.ttf");
        assert_eq!(
            chosen(Platform::Linux, "Bold"),
            ("DejaVuSerif-Bold.ttf".into(), 0, 0.0, false)
        );
        assert_eq!(file(Platform::MacOs, "  "), "Times.ttc");
    }

    #[test]
    fn weight_and_slant_take_the_nearest_face_or_synthesize() {
        let linux = Platform::Linux;
        assert_eq!(file(linux, "Sans Medium"), "DejaVuSans.ttf");
        assert_eq!(file(linux, "Sans Semi-Bold"), "DejaVuSans-Bold.ttf");
        assert_eq!(file(linux, "Sans Light"), "DejaVuSans.ttf");
        assert_eq!(
            file(linux, "Monospace Italic"),
            "DejaVuSansMono-Oblique.ttf"
        );
        assert_eq!(
            chosen(linux, "Sans Italic"),
            ("DejaVuSans.ttf".into(), 0, 0.2, false)
        );
        assert_eq!(
            chosen(linux, "Sans Bold Italic"),
            ("DejaVuSans-Bold.ttf".into(), 0, 0.2, false)
        );
        assert_eq!(
            file(linux, "DejaVu Sans Mono Bold"),
            "DejaVuSansMono-Bold.ttf"
        );
        assert_eq!(
            chosen(linux, "Monaco Bold"),
            ("Monaco.ttf".into(), 0, 0.0, true)
        );
        let macos = Platform::MacOs;
        assert_eq!(chosen(macos, "Sans Thin").1, 2);
        assert_eq!(chosen(macos, "Sans Semi-Light").1, 0);
        assert_eq!(chosen(macos, "Sans Medium").1, 0);
        assert_eq!(chosen(macos, "Sans Semi-Bold").1, 1);
        assert_eq!(
            chosen(macos, "Sans Italic"),
            ("Helvetica.ttc".into(), 3, 0.0, false)
        );
        assert_eq!(
            chosen(macos, "Monaco Bold Italic"),
            ("Monaco.ttf".into(), 0, 0.25, false)
        );
    }

    #[test]
    fn an_empty_index_selects_nothing() {
        let empty = Index::new(Platform::Linux, Vec::new(), Vec::new());
        assert_eq!(empty.choose(&Description::parse("Sans")), None);
    }
}
