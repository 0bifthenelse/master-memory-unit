use std::path::{Component, Path, PathBuf};

/// Memory root when `MMU_ROOT` is not set. README.md gives the command that creates it.
const DEFAULT_MEMORY_ROOT: &str = "/master/memory";

/// Folder of the lasting memory: `MMU_ROOT`, else the default.
pub fn memory_root() -> PathBuf {
    match std::env::var_os("MMU_ROOT") {
        Some(root) if !root.is_empty() => root.into(),
        _ => DEFAULT_MEMORY_ROOT.into(),
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathError {
    #[error("path is empty")]
    Empty,
    #[error("path component contains invalid UTF-8")]
    InvalidUtf8,
    #[error("path component is a dot path segment")]
    DotComponent,
    #[error("path contains a traversal segment")]
    Traversal,
    #[error("path is absolute or names a root/prefix")]
    AbsoluteNamespace,
    #[error("directory name '{0}' is not lowercase ascii [a-z0-9_]")]
    InvalidDirName(String),
    #[error("file name '{0}' is not uppercase ascii [A-Z0-9_] and extensionless")]
    InvalidFileName(String),
    #[error("directory name should be '{0}'")]
    NonSingularDirName(String),
    #[error("file name should be '{0}'")]
    NonSingularFileName(String),
    #[error("path contains a control character")]
    ControlCharacter,
    #[error("RESERVED_PATH: resolved path is inside the reserved 'unit' namespace")]
    Reserved,
    #[error("resolved path escapes the confinement root")]
    Escape,
}

const IRREGULAR: &[(&str, &str)] = &[
    ("children", "child"),
    ("people", "person"),
    ("men", "man"),
    ("women", "woman"),
    ("mice", "mouse"),
    ("geese", "goose"),
    ("teeth", "tooth"),
    ("feet", "foot"),
];

const VES_FORMS: &[(&str, &str)] = &[
    ("calves", "calf"),
    ("dwarves", "dwarf"),
    ("elves", "elf"),
    ("halves", "half"),
    ("knives", "knife"),
    ("leaves", "leaf"),
    ("lives", "life"),
    ("loaves", "loaf"),
    ("selves", "self"),
    ("shelves", "shelf"),
    ("scarves", "scarf"),
    ("thieves", "thief"),
    ("wives", "wife"),
    ("wolves", "wolf"),
];

const IDENTICAL_SPELLINGS: &[&str] = &[
    "analysis",
    "axis",
    "basis",
    "crisis",
    "diagnosis",
    "ethics",
    "gas",
    "news",
    "series",
    "species",
    "status",
    "thesis",
    "values",
];

fn preserve_name_case(original: &str, lowercase: &str) -> String {
    if original
        .bytes()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
    {
        lowercase.to_ascii_uppercase()
    } else {
        lowercase.to_string()
    }
}

fn singularize_lower_token(token: &str) -> String {
    if let Some((_, singular)) = IRREGULAR.iter().find(|(plural, _)| *plural == token) {
        return (*singular).to_string();
    }
    if let Some((_, singular)) = VES_FORMS.iter().find(|(plural, _)| *plural == token) {
        return (*singular).to_string();
    }
    if IDENTICAL_SPELLINGS.contains(&token) || token.len() <= 1 {
        return token.to_string();
    }
    if let Some(stem) = token.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if ["ches", "shes", "xes", "zes", "ses"]
        .iter()
        .any(|suffix| token.ends_with(suffix))
    {
        return token[..token.len() - 2].to_string();
    }
    if token.ends_with("es") {
        return token[..token.len() - 1].to_string();
    }
    if token.ends_with('s')
        && !token.ends_with("ss")
        && !token.ends_with("us")
        && !token.ends_with("is")
    {
        return token[..token.len() - 1].to_string();
    }
    token.to_string()
}

fn canonical_alias(lowercase: &str) -> Option<&'static str> {
    match lowercase {
        "projects" => Some("project"),
        "books" => Some("book"),
        "bookskdp" | "bokskdp" => Some("book_kdp"),
        "xcom" => Some("x_com"),
        _ => None,
    }
}

/// Returns the canonical singular spelling without changing the caller's
/// lower- or upper-case naming convention.
pub fn singularize_name(name: &str) -> String {
    let lowercase = name.to_ascii_lowercase();
    if let Some(alias) = canonical_alias(&lowercase) {
        return preserve_name_case(name, alias);
    }
    let canonical = lowercase
        .split('_')
        .map(singularize_lower_token)
        .collect::<Vec<_>>()
        .join("_");
    preserve_name_case(name, &canonical)
}

pub fn is_singular_name(name: &str) -> bool {
    singularize_name(name) == name
}

pub fn is_valid_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub fn is_valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

pub fn normalize_segment(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| if c == ' ' || c == '-' { '_' } else { c })
        .collect()
}

fn path_component_name(component: Component<'_>) -> Result<&str, PathError> {
    let os = match component {
        Component::Normal(os) => os,
        Component::CurDir | Component::ParentDir => return Err(PathError::Traversal),
        Component::RootDir | Component::Prefix(_) => return Err(PathError::AbsoluteNamespace),
    };
    let name = os.to_str().ok_or(PathError::InvalidUtf8)?;
    if name.chars().any(|character| character.is_control()) {
        return Err(PathError::ControlCharacter);
    }
    if name.starts_with('.') {
        return Err(PathError::DotComponent);
    }
    Ok(name)
}

/// Returns the canonical relative path without touching the filesystem.
pub fn canonicalize_memory_path(path: &Path, final_is_file: bool) -> Result<PathBuf, PathError> {
    let components: Vec<Component<'_>> = path.components().collect();
    if components.is_empty() {
        return Err(PathError::Empty);
    }
    let mut canonical = PathBuf::new();
    for (index, component) in components.iter().enumerate() {
        let name = path_component_name(*component)?;
        let is_final = index + 1 == components.len();
        if is_final && final_is_file {
            if !is_valid_file_name(name) {
                return Err(PathError::InvalidFileName(name.to_string()));
            }
        } else if !is_valid_dir_name(name) {
            return Err(PathError::InvalidDirName(name.to_string()));
        }
        canonical.push(singularize_name(name));
    }
    Ok(canonical)
}

/// Validates a canonical relative path made of directory components plus a
/// final file component. Does not touch the filesystem.
pub fn validate_relative_path(rel: &Path, final_is_file: bool) -> Result<(), PathError> {
    let canonical = canonicalize_memory_path(rel, final_is_file)?;
    if canonical == rel {
        return Ok(());
    }

    let input_components: Vec<Component<'_>> = rel.components().collect();
    let canonical_components: Vec<Component<'_>> = canonical.components().collect();
    for (index, (input, expected)) in input_components
        .iter()
        .zip(canonical_components.iter())
        .enumerate()
    {
        if input.as_os_str() != expected.as_os_str() {
            let suggestion = expected
                .as_os_str()
                .to_str()
                .ok_or(PathError::InvalidUtf8)?
                .to_string();
            return Err(if final_is_file && index + 1 == input_components.len() {
                PathError::NonSingularFileName(suggestion)
            } else {
                PathError::NonSingularDirName(suggestion)
            });
        }
    }
    Err(PathError::Traversal)
}

/// Confines `candidate` (already joined onto the memory root) to live beneath
/// `root_canon`, rejecting symlink escapes. `root_canon` must already be the
/// canonical memory root; it is never resolved again here.
pub fn confine_to_root(root_canon: &Path, candidate: &Path) -> Result<PathBuf, PathError> {
    let mut existing = candidate;
    let mut trailing: Vec<&std::ffi::OsStr> = Vec::new();
    let resolved_existing = loop {
        match std::fs::canonicalize(existing) {
            Ok(p) => break p,
            Err(_) => {
                let file_name = existing.file_name().ok_or(PathError::Escape)?;
                trailing.push(file_name);
                match existing.parent() {
                    Some(p) if !p.as_os_str().is_empty() => existing = p,
                    _ => break root_canon.to_path_buf(),
                }
            }
        }
    };

    if !resolved_existing.starts_with(root_canon) {
        return Err(PathError::Escape);
    }

    let mut full = resolved_existing;
    for segment in trailing.into_iter().rev() {
        full.push(segment);
    }

    if !full.starts_with(root_canon) {
        return Err(PathError::Escape);
    }

    Ok(full)
}

/// Lowercases directory components, uppercases the final component when it
/// names a record, and writes `_` for `-`. Only ASCII case changes.
pub fn canonical_case(raw: &str, final_is_file: bool) -> String {
    let raw = raw.replace('-', "_");
    let parts: Vec<&str> = raw.split('/').collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            if final_is_file && index == last {
                part.to_ascii_uppercase()
            } else {
                part.to_ascii_lowercase()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn sanitize_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for ch in segment.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '_' {
            ch
        } else {
            '_'
        };
        if mapped == '_' && out.ends_with('_') {
            continue;
        }
        out.push(mapped);
    }
    out.trim_matches('_').to_string()
}

/// Builds a valid canonical path suggestion from arbitrary user input.
pub fn suggest_memory_path(raw: &str, final_is_file: bool) -> Option<String> {
    let raw_segments: Vec<&str> = raw
        .trim()
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .collect();
    let last = raw_segments.len().checked_sub(1)?;
    let mut segments = Vec::with_capacity(raw_segments.len());
    for (index, segment) in raw_segments.iter().enumerate() {
        let mut segment = *segment;
        if final_is_file && index == last {
            if let Some((stem, ext)) = segment.rsplit_once('.') {
                if !stem.is_empty()
                    && (1..=5).contains(&ext.len())
                    && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                {
                    segment = stem;
                }
            }
        }
        let cleaned = sanitize_segment(segment);
        if !cleaned.is_empty() {
            segments.push(cleaned);
        }
    }
    if segments.is_empty() {
        return None;
    }
    let cased = canonical_case(&segments.join("/"), final_is_file);
    let canonical = canonicalize_memory_path(Path::new(&cased), final_is_file).ok()?;
    let text = canonical.to_str()?.to_string();
    let first = text.split('/').next().unwrap_or_default();
    if text.is_empty() || matches!(first, "unit" | "internal" | "trash") {
        return None;
    }
    Some(text)
}

/// Fixes ASCII case and `-`, then validates. Errors carry a suggested valid path.
pub fn resolve_input_path(raw: &str, final_is_file: bool) -> Result<String, String> {
    if raw.is_empty() && !final_is_file {
        return Ok(String::new());
    }
    let cased = canonical_case(raw, final_is_file);
    match validate_relative_path(Path::new(&cased), final_is_file) {
        Ok(()) => Ok(cased),
        Err(error) => Err(format!(
            "INVALID_PATH: {error}. suggested_path={}",
            suggest_memory_path(raw, final_is_file).unwrap_or_else(|| "NONE".to_string())
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_namespace_and_file() {
        let rel = Path::new("blockchain/security/audit/REENTRANCY");
        assert!(validate_relative_path(rel, true).is_ok());
    }

    #[test]
    fn resolve_input_path_fixes_case_and_suggests() {
        assert_eq!(
            resolve_input_path("Project/Foo/Note", true),
            Ok("project/foo/NOTE".to_string())
        );
        let err = resolve_input_path("Project/Foo/notes", true).unwrap_err();
        assert!(err.contains("suggested_path=project/foo/NOTE"), "{err}");
        let err = resolve_input_path("project/My App/notes.md", true).unwrap_err();
        assert!(err.starts_with("INVALID_PATH:"), "{err}");
        assert_eq!(
            suggest_memory_path("project/My App/notes.md", true),
            Some("project/my_app/NOTE".to_string())
        );
        assert_eq!(suggest_memory_path("unit/X", true), None);
        assert_eq!(resolve_input_path("", false), Ok(String::new()));
        assert_eq!(
            resolve_input_path("project/Master-Core-Control-Unit", false),
            Ok("project/master_core_control_unit".to_string())
        );
    }

    #[test]
    fn rejects_extension() {
        let rel = Path::new("blockchain/audit/REENTRANCY.txt");
        assert_eq!(
            validate_relative_path(rel, true),
            Err(PathError::InvalidFileName("REENTRANCY.txt".to_string()))
        );
    }

    #[test]
    fn rejects_traversal() {
        let rel = Path::new("blockchain/../etc/PASSWD");
        assert_eq!(validate_relative_path(rel, true), Err(PathError::Traversal));
    }

    #[test]
    fn rejects_dot_component() {
        let rel = Path::new("blockchain/.hidden/RECORD");
        assert_eq!(
            validate_relative_path(rel, true),
            Err(PathError::DotComponent)
        );
    }

    #[test]
    fn rejects_absolute() {
        let rel = Path::new("/etc/PASSWD");
        assert_eq!(
            validate_relative_path(rel, true),
            Err(PathError::AbsoluteNamespace)
        );
    }
    #[test]
    fn singularizes_irregular_and_suffix_forms() {
        assert_eq!(singularize_name("children"), "child");
        assert_eq!(singularize_name("libraries"), "library");
        assert_eq!(singularize_name("leaves"), "leaf");
        assert_eq!(singularize_name("classes"), "class");
        assert_eq!(singularize_name("status"), "status");
        assert_eq!(singularize_name("BOOKS"), "BOOK");
    }

    #[test]
    fn singularizes_aliases_and_compounds() {
        assert_eq!(singularize_name("projects"), "project");
        assert_eq!(singularize_name("bookskdp"), "book_kdp");
        assert_eq!(singularize_name("bokskdp"), "book_kdp");
        assert_eq!(singularize_name("xcom"), "x_com");
        assert_eq!(singularize_name("project_books"), "project_book");
        assert_eq!(singularize_name("PROJECT_BOOKS"), "PROJECT_BOOK");
    }

    #[test]
    fn canonicalizes_and_rejects_noncanonical_components() {
        let path = Path::new("projects/books/BOOKS");
        assert_eq!(
            canonicalize_memory_path(path, true).unwrap(),
            Path::new("project/book/BOOK")
        );
        assert_eq!(
            validate_relative_path(path, true),
            Err(PathError::NonSingularDirName("project".to_string()))
        );
        assert_eq!(
            validate_relative_path(Path::new("project/book/BOOKS"), true),
            Err(PathError::NonSingularFileName("BOOK".to_string()))
        );
    }

    #[test]
    fn confinement_allows_path_inside_root() {
        let dir = std::env::temp_dir().join(format!("mmu_paths_test_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a")).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        let candidate = dir.join("a").join("b.txt");
        let resolved = confine_to_root(&root, &candidate).unwrap();
        assert!(resolved.starts_with(&root));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn confinement_rejects_symlink_escape() {
        let dir =
            std::env::temp_dir().join(format!("mmu_paths_test_escape_{}", std::process::id()));
        let outside =
            std::env::temp_dir().join(format!("mmu_paths_outside_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = std::fs::canonicalize(&dir).unwrap();
        let link = dir.join("escape");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let candidate = link.join("SECRET");
        let result = confine_to_root(&root, &candidate);
        assert_eq!(result, Err(PathError::Escape));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }
}
