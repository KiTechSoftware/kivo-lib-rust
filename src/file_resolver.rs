use crate::{
    native::{Result, fail},
    resolve::{Resolver, ResourceKind, Snapshot},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// A file or existing directory explicitly authorised for one resource kind.
#[derive(Clone, Debug)]
pub struct FileGrant {
    pub kind: ResourceKind,
    pub path: PathBuf,
}
#[derive(Clone, Debug)]
struct Grant {
    path: PathBuf,
    directory: bool,
}

/// Reads local files only. Grants are resolved at construction time.
#[derive(Clone, Debug, Default)]
pub struct FileResolver {
    grants: BTreeMap<ResourceKind, Vec<Grant>>,
}

impl FileResolver {
    pub fn new(grants: impl IntoIterator<Item = FileGrant>) -> Result<Self> {
        let mut out = Self::default();
        for g in grants {
            let path = fs::canonicalize(&g.path)
                .map_err(|_| fail("KIVO_IMPORT", "resolve", "invalid file grant"))?;
            let meta = fs::metadata(&path)
                .map_err(|_| fail("KIVO_IMPORT", "resolve", "invalid file grant"))?;
            if !meta.is_file() && !meta.is_dir() {
                return Err(fail(
                    "KIVO_AUTHORITY",
                    "resolve",
                    "grant must be a file or directory",
                ));
            }
            out.grants.entry(g.kind).or_default().push(Grant {
                path,
                directory: meta.is_dir(),
            });
        }
        Ok(out)
    }
    fn allowed(&self, kind: ResourceKind, path: &Path) -> bool {
        self.grants.get(&kind).is_some_and(|gs| {
            gs.iter()
                .any(|g| path == g.path || g.directory && path.starts_with(&g.path))
        })
    }
}
impl Resolver for FileResolver {
    fn resolve(&self, from: &str, path: &str, kind: ResourceKind) -> Result<Snapshot> {
        let path = if kind == ResourceKind::Import {
            crate::import_path(path)
        } else {
            std::borrow::Cow::Borrowed(path)
        };
        let path = path.as_ref();
        let denied = || fail("KIVO_AUTHORITY", "resolve", "file access denied");
        if path.is_empty() || path.contains("://") {
            return Err(denied());
        }
        let p = Path::new(path);
        let p = if p.is_absolute() {
            p.to_owned()
        } else {
            let base = Path::new(from);
            if !base.is_absolute() {
                return Err(denied());
            }
            base.parent().ok_or_else(denied)?.join(p)
        };
        let actual =
            fs::canonicalize(p).map_err(|_| fail("KIVO_IMPORT", "resolve", "file unavailable"))?;
        if !self.allowed(kind, &actual) {
            return Err(denied());
        }
        let file =
            File::open(&actual).map_err(|_| fail("KIVO_IMPORT", "resolve", "file unavailable"))?;
        if !file.metadata().map_err(|_| denied())?.is_file() {
            return Err(denied());
        }
        // Verify the opened handle still identifies an authorised canonical path.
        let checked = fs::canonicalize(&actual).map_err(|_| denied())?;
        if !self.allowed(kind, &checked) {
            return Err(denied());
        }
        let opened = same_file::Handle::from_file(file.try_clone().map_err(|_| denied())?)
            .map_err(|_| denied())?;
        let target = same_file::Handle::from_path(&checked).map_err(|_| denied())?;
        if opened != target {
            return Err(denied());
        }
        let mut content = Vec::new();
        file.take((crate::limits::current().source_bytes + 1) as u64)
            .read_to_end(&mut content)
            .map_err(|_| fail("KIVO_IMPORT", "resolve", "file read failed"))?;
        if content.len() > crate::limits::current().source_bytes {
            return Err(fail("KIVO_RESOURCE", "resolve", "file source limit"));
        }
        Ok(Snapshot {
            identity: checked.to_string_lossy().into_owned(),
            content,
        })
    }
}
