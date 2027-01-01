use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

const FILE_MENTION_SCHEME: &str = "space-file:";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileLinkResolution {
    Owned {
        root: usize,
        link: WorkspaceFileLink,
    },

    Outside(WorkspaceFileLink),
}

pub(crate) fn first_root_owning<'a>(
    target: &str,
    roots: impl IntoIterator<Item = &'a str>,
) -> Option<FileLinkResolution> {
    let classified = classify_file_link(target)?;
    match classified.kind {
        ClassifiedKind::Relative => roots.into_iter().next().map(|_| FileLinkResolution::Owned {
            root: 0,
            link: classified.link,
        }),

        ClassifiedKind::Mention => roots.into_iter().enumerate().find_map(|(ix, root)| {
            resolve_decoded_path(&classified.link.path, root).map(|path| {
                FileLinkResolution::Owned {
                    root: ix,
                    link: WorkspaceFileLink {
                        path,
                        ..classified.link.clone()
                    },
                }
            })
        }),
        ClassifiedKind::Absolute => {
            for (ix, root) in roots.into_iter().enumerate() {
                if let Some(path) = resolve_decoded_path(&classified.link.path, root) {
                    return Some(FileLinkResolution::Owned {
                        root: ix,
                        link: WorkspaceFileLink {
                            path,
                            ..classified.link.clone()
                        },
                    });
                }
            }
            Some(FileLinkResolution::Outside(WorkspaceFileLink {
                outside: true,
                ..classified.link
            }))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorkspaceFileLink {
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,

    pub outside: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLinkRoot {
    pub chat: Option<String>,
    pub root: String,

    pub local: bool,
}

impl FileLinkRoot {
    pub(crate) fn absolute(&self, link: &WorkspaceFileLink) -> PathBuf {
        Path::new(&self.root).join(&link.path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PathKind {
    File,
    Directory,
    Missing,
}

#[derive(Default)]
pub(crate) struct PathProbes {
    kinds: HashMap<PathBuf, PathKind>,
}

impl PathProbes {
    pub(crate) fn kind(&mut self, path: &Path) -> PathKind {
        if let Some(kind) = self.kinds.get(path) {
            return *kind;
        }
        let kind = match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => PathKind::File,
            Ok(metadata) if metadata.is_dir() => PathKind::Directory,
            _ => PathKind::Missing,
        };
        self.kinds.insert(path.to_path_buf(), kind);
        kind
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InlineCodePath {
    File(String),

    Directory(PathBuf),
}

pub(crate) fn resolve_inline_code_path(
    candidate: &str,
    roots: &[FileLinkRoot],
    context_dirs: &[PathBuf],
    probes: &mut PathProbes,
) -> Option<InlineCodePath> {
    if candidate.is_empty()
        || candidate.trim() != candidate
        || candidate.contains(['\n', '\r'])
        || candidate.contains("://")
        || candidate.starts_with("mailto:")
    {
        return None;
    }
    let (raw, fragment) = split_line_fragment(candidate)?;
    let (raw, suffix) = split_line_suffix(raw)?;
    let decoded: Cow<str> = if raw.contains('%') {
        match percent_decode_path(raw) {
            Some(decoded) => Cow::Owned(decoded),
            None => Cow::Borrowed(raw),
        }
    } else {
        Cow::Borrowed(raw)
    };

    let decoded = decoded.trim_end_matches('/');
    if decoded.is_empty() || !clean_path(decoded) {
        return None;
    }

    let anchor = match fragment.line.or(suffix.line) {
        Some(line) => match fragment.column.or(suffix.column) {
            Some(column) => format!(":{line}:{column}"),
            None => format!(":{line}"),
        },
        None => String::new(),
    };
    let file = |path: &Path| {
        let path = path.to_string_lossy();
        path.starts_with('/')
            .then(|| InlineCodePath::File(format!("file://{}{anchor}", percent_encode_path(&path))))
    };
    if let Some(rest) = decoded.strip_prefix("~/") {
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        return probe_path(&Path::new(&home).join(rest), probes, file);
    }
    if decoded.starts_with('~') {
        return None;
    }
    if Path::new(decoded).has_root() {
        return probe_path(Path::new(decoded), probes, file);
    }
    if has_url_scheme(decoded) {
        return None;
    }
    let relative = safe_relative_path(Path::new(decoded))?;
    for root in roots.iter().filter(|root| root.local) {
        let path = Path::new(&root.root).join(&relative);
        match probes.kind(&path) {
            PathKind::File => return file(&path),
            PathKind::Directory => return Some(InlineCodePath::Directory(path)),
            PathKind::Missing => {}
        }
    }
    for dir in context_dirs {
        let path = dir.join(&relative);
        if probes.kind(&path) == PathKind::File {
            return file(&path);
        }
    }
    None
}

fn probe_path(
    path: &Path,
    probes: &mut PathProbes,
    file: impl Fn(&Path) -> Option<InlineCodePath>,
) -> Option<InlineCodePath> {
    match probes.kind(path) {
        PathKind::File => file(path),
        PathKind::Directory => Some(InlineCodePath::Directory(path.to_path_buf())),
        PathKind::Missing => None,
    }
}

pub(crate) struct FileLink {
    pub absolute: PathBuf,

    pub path: String,
    pub local: bool,
}

struct ClassifiedLink {
    kind: ClassifiedKind,
    link: WorkspaceFileLink,
}

enum ClassifiedKind {
    Mention,

    Relative,

    Absolute,
}

enum LineAnchor {
    None,
    Line { line: u32, column: Option<u32> },
    Invalid,
}

pub(crate) fn resolve_workspace_file_link(
    target: &str,
    workspace_root: &str,
) -> Option<WorkspaceFileLink> {
    let classified = classify_file_link(target)?;
    match classified.kind {
        ClassifiedKind::Mention | ClassifiedKind::Relative => {
            let path = resolve_decoded_path(&classified.link.path, workspace_root)?;
            Some(WorkspaceFileLink {
                path,
                ..classified.link
            })
        }
        ClassifiedKind::Absolute => Some(
            match resolve_decoded_path(&classified.link.path, workspace_root) {
                Some(path) => WorkspaceFileLink {
                    path,
                    ..classified.link
                },
                None => WorkspaceFileLink {
                    outside: true,
                    ..classified.link
                },
            },
        ),
    }
}

fn classify_file_link(target: &str) -> Option<ClassifiedLink> {
    let target = target.trim();
    if target.is_empty() {
        return None;
    }

    if let Some(encoded) = target.strip_prefix(FILE_MENTION_SCHEME) {
        let decoded = percent_decode_path(encoded)?;
        if percent_encode_path(&decoded) != encoded
            || decoded.ends_with('/')
            || decoded.contains(':')
            || !clean_path(&decoded)
        {
            return None;
        }
        return Some(ClassifiedLink {
            kind: ClassifiedKind::Mention,
            link: WorkspaceFileLink {
                path: decoded,
                line: None,
                column: None,
                outside: false,
            },
        });
    }

    let file_url = target.starts_with("file://");
    let raw = if file_url {
        let rest = &target["file://".len()..];

        let host_end = rest.find('/').unwrap_or(rest.len());
        if !rest[..host_end].is_empty() || rest.contains('?') {
            return None;
        }
        &rest[host_end..]
    } else {
        if target.contains("://") || target.starts_with("mailto:") {
            return None;
        }
        target
    };

    let (raw, fragment) = split_line_fragment(raw)?;
    let (raw, suffix) = split_line_suffix(raw)?;
    let decoded: Cow<str> = if raw.contains('%') {
        match percent_decode_path(raw) {
            Some(decoded) => Cow::Owned(decoded),

            None => Cow::Borrowed(raw),
        }
    } else {
        Cow::Borrowed(raw)
    };
    if decoded.is_empty() || !clean_path(&decoded) {
        return None;
    }
    let kind = if decoded.starts_with('/') {
        if decoded.len() == 1
            || decoded.starts_with("//")
            || decoded.ends_with('/')
            || (!file_url && !file_name(&decoded).contains('.'))
        {
            return None;
        }
        ClassifiedKind::Absolute
    } else {
        if file_url || decoded.starts_with('~') || has_url_scheme(&decoded) {
            return None;
        }
        if !file_name(&decoded).contains('.') {
            return None;
        }
        ClassifiedKind::Relative
    };
    Some(ClassifiedLink {
        kind,
        link: WorkspaceFileLink {
            path: decoded.into_owned(),
            line: fragment.line.or(suffix.line),
            column: fragment.column.or(suffix.column),
            outside: false,
        },
    })
}

pub(crate) fn without_location(target: &str) -> &str {
    split_line_fragment(target)
        .and_then(|(path, _)| split_line_suffix(path))
        .map_or(target, |(path, _)| path)
}

#[derive(Default)]
struct ParsedAnchor {
    line: Option<u32>,
    column: Option<u32>,
}

fn split_line_fragment(target: &str) -> Option<(&str, ParsedAnchor)> {
    let Some((path, fragment)) = target.rsplit_once('#') else {
        return Some((target, ParsedAnchor::default()));
    };
    if fragment.is_empty() {
        return Some((path, ParsedAnchor::default()));
    }
    if fragment.contains('/') {
        return Some((target, ParsedAnchor::default()));
    }
    match parse_anchor(fragment) {
        LineAnchor::Invalid => None,
        LineAnchor::None => Some((path, ParsedAnchor::default())),
        LineAnchor::Line { line, column } => Some((
            path,
            ParsedAnchor {
                line: Some(line),
                column,
            },
        )),
    }
}

fn split_line_suffix(target: &str) -> Option<(&str, ParsedAnchor)> {
    let Some(colon) = target.rfind(':') else {
        return Some((target, ParsedAnchor::default()));
    };
    let last = &target[colon + 1..];
    if let Some((start, end)) = last.split_once('-') {
        let (Ok(start), Ok(end)) = (start.parse::<u32>(), end.parse::<u32>()) else {
            return Some((target, ParsedAnchor::default()));
        };
        return if start == 0 || end < start {
            None
        } else {
            Some((
                &target[..colon],
                ParsedAnchor {
                    line: Some(start),
                    column: None,
                },
            ))
        };
    }
    if last.parse::<u32>().is_ok_and(|number| number == 0) {
        return None;
    }
    let Some(last_number) = positive_number(last) else {
        return Some((target, ParsedAnchor::default()));
    };
    let before = &target[..colon];
    let anchor = match before.rfind(':') {
        Some(colon2) => match positive_number(&before[colon2 + 1..]) {
            Some(line) => (
                &before[..colon2],
                ParsedAnchor {
                    line: Some(line),
                    column: Some(last_number),
                },
            ),

            None if before[colon2 + 1..].parse::<u32>() == Ok(0) => return None,
            None => (
                before,
                ParsedAnchor {
                    line: Some(last_number),
                    column: None,
                },
            ),
        },
        None => (
            before,
            ParsedAnchor {
                line: Some(last_number),
                column: None,
            },
        ),
    };
    Some(anchor)
}

fn parse_anchor(fragment: &str) -> LineAnchor {
    let Some(rest) = fragment.strip_prefix('L') else {
        return LineAnchor::None;
    };
    let (start_part, end_part) = match rest.split_once('-') {
        Some((start, end)) => (start, Some(end.strip_prefix('L').unwrap_or(end))),
        None => (rest, None),
    };
    let Some((line, column)) = parse_line_column(start_part) else {
        return LineAnchor::None;
    };
    if line == 0 || column == Some(0) {
        return LineAnchor::Invalid;
    }
    if let Some(end_part) = end_part {
        let Some((end, end_column)) = parse_line_column(end_part) else {
            return LineAnchor::None;
        };
        if end < line || end_column == Some(0) {
            return LineAnchor::Invalid;
        }
    }
    LineAnchor::Line { line, column }
}

fn parse_line_column(value: &str) -> Option<(u32, Option<u32>)> {
    let (line, column) = match value.split_once('C') {
        Some((line, column)) => (line, Some(column)),
        None => (value, None),
    };
    let line = line.parse::<u32>().ok()?;
    let column = match column {
        Some(column) => Some(column.parse::<u32>().ok()?),
        None => None,
    };
    Some((line, column))
}

fn resolve_decoded_path(target: &str, root: &str) -> Option<String> {
    let root = Path::new(root);

    let relative = if Path::new(target).has_root() {
        Path::new(target).strip_prefix(root).ok()?
    } else {
        Path::new(target)
    };
    safe_relative_path(relative)
}

fn safe_relative_path(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn clean_path(path: &str) -> bool {
    !path.contains(['\\', '?'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .enumerate()
            .all(|(index, part)| !(part.is_empty() && index != 0) && !matches!(part, "." | ".."))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn has_url_scheme(path: &str) -> bool {
    let mut chars = path.chars();
    if !chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
    {
        return false;
    }
    for character in chars {
        match character {
            ':' => return true,
            character
                if character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.') => {}
            _ => return false,
        }
    }
    false
}

fn positive_number(value: &str) -> Option<u32> {
    value.parse::<u32>().ok().filter(|number| *number > 0)
}

fn percent_decode_path(encoded: &str) -> Option<String> {
    let raw = encoded.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut at = 0;
    while at < raw.len() {
        if raw[at] == b'%' {
            let hex = std::str::from_utf8(raw.get(at + 1..at + 3)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            bytes.push(raw[at]);
            at += 1;
        }
    }
    String::from_utf8(bytes).ok()
}

fn percent_encode_path(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(path: &str, line: Option<u32>, column: Option<u32>) -> WorkspaceFileLink {
        WorkspaceFileLink {
            path: path.into(),
            line,
            column,
            outside: false,
        }
    }

    fn outside_link(path: &str) -> WorkspaceFileLink {
        WorkspaceFileLink {
            path: path.into(),
            line: None,
            column: None,
            outside: true,
        }
    }

    fn owned(ix: usize, link: WorkspaceFileLink) -> FileLinkResolution {
        FileLinkResolution::Owned { root: ix, link }
    }

    fn resolution_eq(actual: Option<FileLinkResolution>, expected: FileLinkResolution) -> bool {
        match (actual, expected) {
            (
                Some(FileLinkResolution::Owned { root, link }),
                FileLinkResolution::Owned {
                    root: expected_root,
                    link: expected_link,
                },
            ) => root == expected_root && link == expected_link,
            (Some(FileLinkResolution::Outside(link)), FileLinkResolution::Outside(expected)) => {
                link == expected
            }
            _ => false,
        }
    }

    #[test]
    fn resolution_widens_from_the_linking_root_to_parent_and_projects() {
        let repo = "/home/dev/project";
        let parent = "/home/dev/parent";
        let roots = [repo, parent];

        assert!(resolution_eq(
            first_root_owning("src/lib.rs", roots),
            owned(0, link("src/lib.rs", None, None))
        ));

        assert!(resolution_eq(
            first_root_owning(&format!("{parent}/README.md"), roots),
            owned(1, link("README.md", None, None))
        ));

        assert!(first_root_owning("../outside.md", roots).is_none());
        assert!(first_root_owning("elsewhere/file", roots).is_none());

        assert!(resolution_eq(
            first_root_owning("/tmp/elsewhere.md", roots),
            FileLinkResolution::Outside(outside_link("/tmp/elsewhere.md"))
        ));
        assert!(resolution_eq(
            first_root_owning("/tmp/elsewhere.md#L9", roots),
            FileLinkResolution::Outside(WorkspaceFileLink {
                path: "/tmp/elsewhere.md".into(),
                line: Some(9),
                column: None,
                outside: true,
            })
        ));
    }

    #[test]
    fn resolves_relative_absolute_and_location_links() {
        let root = "/work/space";
        assert_eq!(
            resolve_workspace_file_link("crates/ui/src/lib.rs", root),
            Some(link("crates/ui/src/lib.rs", None, None))
        );
        assert_eq!(
            resolve_workspace_file_link("/work/space/crates/ui/src/lib.rs:42:7", root),
            Some(link("crates/ui/src/lib.rs", Some(42), Some(7)))
        );
        assert_eq!(
            resolve_workspace_file_link("file:///work/space/README.md#L12", root),
            Some(link("README.md", Some(12), None))
        );
    }

    #[test]
    fn decodes_relative_and_absolute_paths_once() {
        let root = "/work/space";
        for (target, path) in [
            (
                "2026-09-26/Some%20Folder/it's%20here.txt",
                "2026-09-26/Some Folder/it's here.txt",
            ),
            (
                "/work/space/2026-09-26/Some%20Folder/it's%20here.txt",
                "2026-09-26/Some Folder/it's here.txt",
            ),
            ("file:///work/space/a%20b.md", "a b.md"),
            ("%2Ehidden%2Ffile.rs", ".hidden/file.rs"),
        ] {
            assert_eq!(
                resolve_workspace_file_link(target, root),
                Some(link(path, None, None)),
                "{target}"
            );
        }

        assert_eq!(
            resolve_workspace_file_link("docs%2Fnote.md", root),
            Some(link("docs/note.md", None, None))
        );

        assert_eq!(
            resolve_workspace_file_link("/tmp/Some%20Folder/it's%20here.txt", root),
            Some(WorkspaceFileLink {
                path: "/tmp/Some Folder/it's here.txt".into(),
                line: None,
                column: None,
                outside: true,
            })
        );

        assert_eq!(
            resolve_workspace_file_link("a%zz.md", root),
            Some(link("a%zz.md", None, None))
        );
        assert_eq!(
            resolve_workspace_file_link("a%2.md", root),
            Some(link("a%2.md", None, None))
        );

        assert!(resolve_workspace_file_link("%2E%2E/secret.md", root).is_none());
        assert!(resolve_workspace_file_link("a%5Cb.md", root).is_none());
        assert!(resolve_workspace_file_link("a%00b.md", root).is_none());
    }

    #[test]
    fn line_forms_all_open_at_their_first_line() {
        let root = "/work/space";
        for (target, expected) in [
            ("src/lib.rs#L12", (Some(12), None)),
            ("src/lib.rs#L12C5", (Some(12), Some(5))),
            ("src/lib.rs#L12-L20", (Some(12), None)),
            ("src/lib.rs#L12-20", (Some(12), None)),
            ("src/lib.rs#L12C1-L20C3", (Some(12), Some(1))),
            ("src/lib.rs:12", (Some(12), None)),
            ("src/lib.rs:12:5", (Some(12), Some(5))),
            ("src/lib.rs:12-20", (Some(12), None)),
        ] {
            assert_eq!(
                resolve_workspace_file_link(target, root),
                Some(link("src/lib.rs", expected.0, expected.1)),
                "{target}"
            );
        }
    }

    #[test]
    fn zero_lines_and_reversed_ranges_are_not_links() {
        let root = "/work/space";
        for target in [
            "src/lib.rs:0",
            "src/lib.rs:0:5",
            "src/lib.rs:12:0",
            "src/lib.rs:0-4",
            "src/lib.rs:4-0",
            "src/lib.rs:20-10",
            "src/lib.rs#L0",
            "src/lib.rs#L0-L3",
            "src/lib.rs#L20-L10",
            "src/lib.rs#L5-3",
            "src/lib.rs#L5-L3",
        ] {
            assert!(
                resolve_workspace_file_link(target, root).is_none(),
                "{target}"
            );
        }
    }

    #[test]
    fn unrecognized_fragments_drop_without_killing_the_link() {
        let root = "/work/space";
        for (target, path) in [
            ("docs/readme.md#install", "docs/readme.md"),
            ("docs/readme.md#", "docs/readme.md"),
            ("docs/a.md#v1.2", "docs/a.md"),
        ] {
            assert_eq!(
                resolve_workspace_file_link(target, root),
                Some(link(path, None, None)),
                "{target}"
            );
        }

        assert_eq!(
            resolve_workspace_file_link("docs/we#ird/file.md", root),
            Some(link("docs/we#ird/file.md", None, None))
        );
    }

    #[test]
    fn absolute_paths_follow_the_strict_shape() {
        let root = "/work/space";

        for target in [
            "//work/space/a.md",
            "/",
            "/work/space/",
            "/work/space",
            "/other/dir/",
        ] {
            assert!(
                resolve_workspace_file_link(target, root).is_none(),
                "{target}"
            );
        }

        assert!(resolve_workspace_file_link("/usr/bin/ls", root).is_none());
        assert!(resolve_workspace_file_link("/usr/local/bin", root).is_none());
        assert!(resolve_workspace_file_link("/.config/env", root).is_none());
        assert_eq!(
            resolve_workspace_file_link("/usr/lib/libc.so", root),
            Some(outside_link("/usr/lib/libc.so"))
        );

        assert_eq!(
            resolve_workspace_file_link("file:///usr/bin/ls", root),
            Some(outside_link("/usr/bin/ls"))
        );
        assert_eq!(
            resolve_workspace_file_link("file:///work/space/src", root),
            Some(link("src", None, None))
        );

        assert_eq!(
            resolve_workspace_file_link("/etc/.env", root),
            Some(outside_link("/etc/.env"))
        );

        for target in ["/tmp/a?b.md", "/tmp/a\nb.md"] {
            assert!(resolve_workspace_file_link(target, root).is_none());
        }
        assert!(resolve_workspace_file_link("/tmp/%3Fb.md", root).is_none());
    }

    #[test]
    fn an_inline_code_target_reopens_through_the_file_link_resolution() {
        let roots = ["/repo dir", "/other"];
        assert!(resolution_eq(
            first_root_owning("file:///repo%20dir/Makefile:12", roots),
            owned(0, link("Makefile", Some(12), None))
        ));
        assert!(resolution_eq(
            first_root_owning(
                "file:///repo%20dir/2026-09-28/Some%20Title/SOURCES.md#L4",
                roots
            ),
            owned(0, link("2026-09-28/Some Title/SOURCES.md", Some(4), None))
        ));
        assert!(matches!(
            first_root_owning("file:///elsewhere/notes.md", roots),
            Some(FileLinkResolution::Outside(link)) if link.path == "/elsewhere/notes.md"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn inline_code_spans_probe_only_paths_that_exist() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("checkout");
        std::fs::create_dir_all(root.join("Some Title")).unwrap();
        std::fs::write(root.join("Some Title/Some Title.txt"), "x").unwrap();
        std::fs::write(root.join("Makefile"), "x").unwrap();
        let local = vec![FileLinkRoot {
            chat: Some("chat".into()),
            root: root.to_string_lossy().into_owned(),
            local: true,
        }];
        let mut probes = PathProbes::default();
        let target = |path: &Path| format!("file://{}", path.to_string_lossy().replace(' ', "%20"));

        assert_eq!(
            resolve_inline_code_path(
                "Some%20Title/Some%20Title.txt#L12",
                &local,
                &[],
                &mut probes
            ),
            Some(InlineCodePath::File(format!(
                "{}:12",
                target(&root.join("Some Title/Some Title.txt"))
            )))
        );

        assert!(matches!(
            resolve_inline_code_path("Makefile", &local, &[], &mut probes),
            Some(InlineCodePath::File(t)) if t == target(&root.join("Makefile"))
        ));

        assert!(matches!(
            resolve_inline_code_path("Some Title/", &local, &[], &mut probes),
            Some(InlineCodePath::Directory(d)) if d == root.join("Some Title")
        ));

        assert!(matches!(
            resolve_inline_code_path(
                "Some Title.txt",
                &local,
                &[root.join("Some Title")],
                &mut probes
            ),
            Some(InlineCodePath::File(t))
                if t == target(&root.join("Some Title/Some Title.txt"))
        ));

        assert!(resolve_inline_code_path("missing.md", &local, &[], &mut probes).is_none());
        assert!(
            resolve_inline_code_path("https://example.com/x.md", &local, &[], &mut probes)
                .is_none()
        );
        assert!(resolve_inline_code_path("../outside.md", &local, &[], &mut probes).is_none());

        let remote = vec![FileLinkRoot {
            chat: Some("chat".into()),
            root: root.to_string_lossy().into_owned(),
            local: false,
        }];
        assert!(resolve_inline_code_path("Makefile", &remote, &[], &mut probes).is_none());
    }

    #[test]
    fn relative_paths_follow_the_strict_shape() {
        let root = "/work/space";
        for target in [
            "~/notes.md",
            "#section",
            "?query.md",
            "src/Makefile",
            "Makefile",
            "a:b/file.md",
            "C:\\dir\\file.md",
            "C:/dir/file.md",
            "https://example.com/file.rs",
            "mailto:dev@example.com",
            "../secret.rs",
            "src/../../secret.rs",
            "src/./lib.rs",
            "src//lib.rs",
        ] {
            assert!(
                resolve_workspace_file_link(target, root).is_none(),
                "{target}"
            );
        }

        assert_eq!(
            resolve_workspace_file_link("/work/space-other/src/lib.rs", root),
            Some(outside_link("/work/space-other/src/lib.rs"))
        );

        assert_eq!(
            resolve_workspace_file_link(".env", root),
            Some(link(".env", None, None))
        );
        assert_eq!(
            resolve_workspace_file_link("docs/.env", root),
            Some(link("docs/.env", None, None))
        );
        assert!(resolve_workspace_file_link("docs.v2/readme", root).is_none());
    }

    #[test]
    fn file_scheme_requires_an_empty_host() {
        let root = "/work/space";
        for target in [
            "file://localhost/work/space/a.md",
            "file://host/work/space/a.md",
            "file:///work/space/a.md?query",
            "file://a.md",
        ] {
            assert!(
                resolve_workspace_file_link(target, root).is_none(),
                "{target}"
            );
        }
        assert_eq!(
            resolve_workspace_file_link("file:///work/space/a%20b.md", root),
            Some(link("a b.md", None, None))
        );
    }

    #[test]
    fn outside_absolute_paths_resolve_as_host_files() {
        let root = "/work/space";
        assert_eq!(
            resolve_workspace_file_link("/tmp/elsewhere/INFORME.md", root),
            Some(outside_link("/tmp/elsewhere/INFORME.md"))
        );
        assert_eq!(
            resolve_workspace_file_link("/tmp/elsewhere/INFORME.md:4:2", root),
            Some(WorkspaceFileLink {
                path: "/tmp/elsewhere/INFORME.md".into(),
                line: Some(4),
                column: Some(2),
                outside: true,
            })
        );
    }

    #[test]
    fn resolves_canonical_file_mentions() {
        assert_eq!(
            resolve_workspace_file_link("space-file:src/a%20file.rs", "/work/space"),
            Some(link("src/a file.rs", None, None))
        );
        assert!(resolve_workspace_file_link("space-file:src/%61.rs", "/work/space").is_none());
        assert!(resolve_workspace_file_link("space-file:src/", "/work/space").is_none());

        assert_eq!(
            resolve_workspace_file_link("space-file:Makefile", "/work/space"),
            Some(link("Makefile", None, None))
        );

        assert_eq!(
            resolve_workspace_file_link("space-file:/work/space/a.md", "/work/space"),
            Some(link("a.md", None, None))
        );
        assert!(resolve_workspace_file_link("space-file:/tmp/a.md", "/work/space").is_none());
    }
}
