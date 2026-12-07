//! The output folder of `--images-dir`: created new, written only through a held directory
//! descriptor, never through a symbolic link.
//!
//! The parent is opened one path component at a time with `O_NOFOLLOW | O_DIRECTORY`, so no
//! component may be a symbolic link; the folder is made with `mkdirat` (it must not exist) and
//! opened with `O_NOFOLLOW`. Files are written to a temporary name created with
//! `O_CREAT | O_EXCL | O_NOFOLLOW`, synced to disk (`fsync`) and renamed into place with
//! `RENAME_NOREPLACE`, so a name never holds a partial file after a crash; the folders' entries
//! are synced before `manifest.jsonl` is written, and the folder again after it. Images go to
//! one subfolder per page (`page-0012/image-003.webp`), made with `mkdirat` (mode 0700, it must
//! not exist) under the folder's descriptor and opened with `O_NOFOLLOW`; files are 0600.
//! Whatever the umask, nothing is readable by others: copy or `chmod` the files to share them.
//! Names are checked against the layout's pattern ([`super::layout::valid_rel`]): no document
//! string reaches a path.
//!
//! `--images-resume` opens an existing folder ([`OutDir::open_existing`]) the same way: page
//! folders already there are reused (opened with `O_NOFOLLOW`), files are still created new
//! (`RENAME_NOREPLACE`: an existing file is never overwritten), `manifest.jsonl` alone is
//! replaced ([`OutDir::replace`], an atomic rename), and [`OutDir::remove`] removes only what
//! this run created, never the folder or what was there.

use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

/// The folder being written: its descriptor and its parent's, the page subfolders made in it
/// (with the one in use held open), and the files created (subfolder, name).
pub struct OutDir {
    parent: OwnedFd,
    name: std::ffi::OsString,
    dir: OwnedFd,
    created: Vec<(Option<String>, String)>,
    subdirs: std::collections::HashSet<String>,
    /// the page subfolders this run made (the others were there: `existing`)
    made: Vec<String>,
    /// the folder was there before this run (`--images-resume`)
    existing: bool,
    /// the subfolder last written to, and its descriptor
    current: Option<(String, OwnedFd)>,
}

fn err(what: &str, e: Errno) -> String {
    format!("{what}: {}", std::io::Error::from(e))
}

impl OutDir {
    /// Creates `path` (mode 0700). Fails when it exists, when its parent does not, or when any
    /// component of the path is a symbolic link.
    pub fn create(path: &Path) -> Result<OutDir, String> {
        let (parent, name) = open_parent(path, "--images-dir must end in a folder name")?;
        rustix::fs::mkdirat(&parent, &name, Mode::from_raw_mode(0o700)).map_err(|e| {
            if e == Errno::EXIST {
                format!("{} already exists", path.display())
            } else {
                err(&format!("creating {}", path.display()), e)
            }
        })?;
        let dir = rustix::fs::openat(
            &parent,
            &name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        );
        let dir = match dir {
            Ok(d) => d,
            Err(e) => {
                let _ = rustix::fs::unlinkat(&parent, &name, AtFlags::REMOVEDIR);
                return Err(err(&format!("opening {}", path.display()), e));
            }
        };
        Ok(OutDir {
            parent,
            name,
            dir,
            created: Vec::new(),
            subdirs: std::collections::HashSet::new(),
            made: Vec::new(),
            existing: false,
            current: None,
        })
    }

    /// Opens the existing folder `path` (no component may be a symbolic link), for
    /// `--images-resume`.
    pub fn open_existing(path: &Path) -> Result<OutDir, String> {
        let (parent, name) = open_parent(path, "--images-resume must end in a folder name")?;
        let dir = rustix::fs::openat(
            &parent,
            &name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| err(&format!("opening {}", path.display()), e))?;
        Ok(OutDir {
            parent,
            name,
            dir,
            created: Vec::new(),
            subdirs: std::collections::HashSet::new(),
            made: Vec::new(),
            existing: true,
            current: None,
        })
    }

    /// Regular file `name` (`manifest.jsonl`) in the folder, opened for reading without
    /// following a symbolic link, with its length; `Ok(None)` when it does not exist.
    pub fn open_read(&self, name: &str) -> Result<Option<(std::fs::File, u64)>, String> {
        let fd = match rustix::fs::openat(
            &self.dir,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(err(&format!("opening {name}"), e)),
        };
        let st = rustix::fs::fstat(&fd).map_err(|e| err(&format!("reading {name}"), e))?;
        if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::RegularFile {
            return Err(format!("{name} is not a regular file"));
        }
        Ok(Some((std::fs::File::from(fd), st.st_size as u64)))
    }

    /// The descriptor of page subfolder `sub`: made (0700, must not exist) the first time,
    /// reopened without following links after another subfolder was used.
    fn subdir(&mut self, sub: &str) -> Result<&OwnedFd, String> {
        if self.current.as_ref().is_none_or(|(n, _)| n != sub) {
            self.current = None;
            if !self.subdirs.contains(sub) {
                match rustix::fs::mkdirat(&self.dir, sub, Mode::from_raw_mode(0o700)) {
                    Ok(()) => self.made.push(sub.to_string()),
                    // a resumed folder's page folder (opened below without following links)
                    Err(Errno::EXIST) if self.existing => {}
                    Err(e) => return Err(err(&format!("creating {sub}"), e)),
                }
                self.subdirs.insert(sub.to_string());
            }
            let fd = rustix::fs::openat(
                &self.dir,
                sub,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| err(&format!("opening {sub}"), e))?;
            self.current = Some((sub.to_string(), fd));
        }
        Ok(&self.current.as_ref().expect("set above").1)
    }

    /// Writes `data` as `name` (checked with [`valid_name`]: `manifest.jsonl`, or a page
    /// subfolder and a file in it), which must not exist.
    pub fn write(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        if !valid_name(name) {
            return Err("invalid file name".into());
        }
        let (sub, file) = match name.split_once('/') {
            Some((d, f)) => (Some(d.to_string()), f),
            None => (None, name),
        };
        if let Some(d) = &sub {
            self.subdir(d)?;
        }
        let at: &OwnedFd = match (&sub, &self.current) {
            (Some(_), Some((_, fd))) => fd,
            _ => &self.dir,
        };
        let tmp = format!(".{file}.part");
        let fd = rustix::fs::openat(
            at,
            tmp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|e| err(&format!("creating {name}"), e))?;
        self.created.push((sub.clone(), tmp.clone()));
        let mut f = std::fs::File::from(fd);
        f.write_all(data).map_err(|e| format!("writing {name}: {e}"))?;
        // on disk before its name appears: after a crash the name holds the whole file or
        // is absent, never an empty or partial one (the folder's entries are synced by
        // `sync` and `sync_top`)
        f.sync_all().map_err(|e| format!("syncing {name}: {e}"))?;
        drop(f);
        rustix::fs::renameat_with(at, tmp.as_str(), at, file, RenameFlags::NOREPLACE)
            .map_err(|e| err(&format!("renaming {name}"), e))?;
        self.created.pop();
        self.created.push((sub, file.to_string()));
        Ok(())
    }

    /// Replaces `manifest.jsonl` with `data` in one rename (a resumed folder's manifest): the
    /// old one stays until the new one is whole on disk.
    pub fn replace(&mut self, name: &str, data: &[u8]) -> Result<(), String> {
        if name != super::manifest::NAME {
            return Err("invalid file name".into());
        }
        let tmp = format!(".{name}.part");
        let fd = rustix::fs::openat(
            &self.dir,
            tmp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|e| err(&format!("creating {name}"), e))?;
        self.created.push((None, tmp.clone()));
        let mut f = std::fs::File::from(fd);
        f.write_all(data).and_then(|()| f.sync_all()).map_err(|e| format!("writing {name}: {e}"))?;
        drop(f);
        rustix::fs::renameat(&self.dir, tmp.as_str(), &self.dir, name)
            .map_err(|e| err(&format!("renaming {name}"), e))?;
        // the new manifest is not this run's to remove
        self.created.pop();
        Ok(())
    }

    /// Flushes the entries of the page subfolders and of the folder to disk.
    pub fn sync(&mut self) -> Result<(), String> {
        self.current = None;
        let mut subs: Vec<&String> = self.subdirs.iter().collect();
        subs.sort();
        for d in subs {
            let fd = rustix::fs::openat(
                &self.dir,
                d.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| err("opening a page folder", e))?;
            rustix::fs::fsync(&fd).map_err(|e| err("syncing a page folder", e))?;
        }
        self.sync_top()
    }

    /// Flushes the folder's own entries (not its page subfolders') to disk.
    pub fn sync_top(&self) -> Result<(), String> {
        rustix::fs::fsync(&self.dir).map_err(|e| err("syncing the folder", e))
    }

    /// Removes the files written, the page subfolders made and the folder (a folder that
    /// something else put a file in stays, and this fails). A resumed folder keeps itself and
    /// everything that was in it: only this run's files and page folders go.
    pub fn remove(mut self) -> Result<(), String> {
        self.current = None;
        for (sub, n) in &self.created {
            match sub {
                None => {
                    let _ = rustix::fs::unlinkat(&self.dir, n.as_str(), AtFlags::empty());
                }
                Some(d) => {
                    let opened = rustix::fs::openat(
                        &self.dir,
                        d.as_str(),
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    );
                    if let Ok(fd) = opened {
                        let _ = rustix::fs::unlinkat(&fd, n.as_str(), AtFlags::empty());
                    }
                }
            }
        }
        for d in &self.made {
            let _ = rustix::fs::unlinkat(&self.dir, d.as_str(), AtFlags::REMOVEDIR);
        }
        if self.existing {
            return Ok(());
        }
        drop(self.dir);
        rustix::fs::unlinkat(&self.parent, &self.name, AtFlags::REMOVEDIR).map_err(|e| err("removing the folder", e))
    }
}

fn traversal_flags() -> OFlags {
    #[cfg(target_os = "macos")]
    let access = OFlags::RDONLY;
    #[cfg(not(target_os = "macos"))]
    let access = OFlags::PATH;
    access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// The parent of `path`, opened one component at a time with `O_NOFOLLOW` (no component may be
/// a symbolic link), and the last component, which must be a name (else `Err(not_a_name)`).
fn open_parent(path: &Path, not_a_name: &str) -> Result<(OwnedFd, std::ffi::OsString), String> {
    let name = match path.components().next_back() {
        Some(Component::Normal(n)) => n.to_os_string(),
        _ => return Err(not_a_name.into()),
    };
    let parent_path = path.parent().unwrap_or(Path::new(""));
    let dir_flags = traversal_flags();
    let start: &OsStr = if parent_path.is_absolute() { OsStr::new("/") } else { OsStr::new(".") };
    let mut fd = rustix::fs::open(start, dir_flags, Mode::empty()).map_err(|e| err("opening the parent", e))?;
    for c in parent_path.components() {
        let step: &OsStr = match c {
            Component::RootDir | Component::CurDir => continue,
            Component::Prefix(_) => return Err("unsupported path".into()),
            Component::ParentDir => OsStr::new(".."),
            Component::Normal(n) => n,
        };
        fd = rustix::fs::openat(&fd, step, dir_flags, Mode::empty()).map_err(|e| {
            if e == Errno::NOTDIR || e == Errno::LOOP {
                format!("{} is a symbolic link or not a folder", Path::new(step).display())
            } else {
                err("opening the parent", e)
            }
        })?;
    }
    // O_PATH descriptors cannot be used for mkdirat on every kernel: reopen the parent
    let parent = rustix::fs::openat(
        &fd,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| err("opening the parent", e))?;
    Ok((parent, name))
}

/// A new file (`--images-plan-out`), written like the files of [`OutDir`]: through its parent's
/// descriptor, held from [`NewFile::reserve`] on and reached without following a symbolic link,
/// to a temporary name (`O_EXCL | O_NOFOLLOW`) renamed into place with `RENAME_NOREPLACE`, so the
/// file appears whole or not at all and never replaces anything.
pub struct NewFile {
    parent: OwnedFd,
    name: std::ffi::OsString,
    shown: String,
}

impl NewFile {
    /// Opens the parent of `path`; fails when a component is a symbolic link or `path` exists.
    pub fn reserve(path: &Path) -> Result<NewFile, String> {
        let (parent, name) = open_parent(path, "must end in a file name")?;
        let shown = path.display().to_string();
        match rustix::fs::statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(format!("{shown} already exists")),
            Err(Errno::NOENT) => {}
            Err(e) => return Err(err(&format!("checking {shown}"), e)),
        }
        Ok(NewFile { parent, name, shown })
    }

    /// The parent's descriptor, the file's name in it and its path as shown in messages, for a
    /// file written as it goes (`pdftomarkdown --page-facts`, see `src/facts_file.rs`).
    pub fn into_parts(self) -> (OwnedFd, std::ffi::OsString, String) {
        (self.parent, self.name, self.shown)
    }

    /// Writes `data` as the file; nothing is left behind when this fails.
    pub fn write(self, data: &[u8]) -> Result<(), String> {
        let mut tmp = std::ffi::OsString::from(".");
        tmp.push(&self.name);
        tmp.push(format!(".{}.part", std::process::id()));
        let fd = rustix::fs::openat(
            &self.parent,
            &tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|e| err(&format!("creating {}", self.shown), e))?;
        let mut f = std::fs::File::from(fd);
        // the data on disk before the name appears, then the name itself
        let written = f
            .write_all(data)
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("writing {}: {e}", self.shown))
            .and_then(|()| {
                rustix::fs::renameat_with(&self.parent, &tmp, &self.parent, &self.name, RenameFlags::NOREPLACE)
                    .map_err(|e| err(&format!("renaming to {}", self.shown), e))
            })
            .and_then(|()| rustix::fs::fsync(&self.parent).map_err(|e| err(&format!("syncing {}", self.shown), e)));
        drop(f);
        if written.is_err() {
            let _ = rustix::fs::unlinkat(&self.parent, &tmp, AtFlags::empty());
        }
        written
    }
}

/// Where a named output lands: its folder's device and inode (the folder reached without
/// following symbolic links, `..` resolved by the walk) and its name in it. Two paths with the
/// same key name the same entry, however they are spelled (`a/b.md`, `./a/../a/b.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DestKey {
    dev: u64,
    ino: u64,
    name: std::ffi::OsString,
}

/// The [`DestKey`] of `path` (its folder must exist and be reached without symbolic links).
pub fn dest_key(path: &Path) -> Result<DestKey, String> {
    let (parent, name) = open_parent(path, "must end in a file name")?;
    key_of(&parent, name)
}

/// The [`DestKey`] of a path written by something that follows symbolic links (a batch's
/// Markdown, written through `std::fs`): its folder reached by following them, its last
/// component as the name. Fails when the folder cannot be reached or the path does not end in a
/// name.
pub fn dest_key_following(path: &Path) -> Result<DestKey, String> {
    let name = match path.components().next_back() {
        Some(Component::Normal(n)) => n.to_os_string(),
        _ => return Err(format!("{} does not end in a file name", path.display())),
    };
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let st = rustix::fs::stat(parent).map_err(|e| err(&format!("checking the folder of {}", path.display()), e))?;
    let (dev, ino) = dev_ino(&st);
    Ok(DestKey { dev, ino, name })
}

fn key_of(parent: &OwnedFd, name: std::ffi::OsString) -> Result<DestKey, String> {
    let st = rustix::fs::fstat(parent).map_err(|e| err("checking the parent", e))?;
    let (dev, ino) = dev_ino(&st);
    Ok(DestKey { dev, ino, name })
}

/// (device, inode) of `st`, whatever their integer types on this platform.
#[allow(clippy::unnecessary_cast)] // u64 on Linux, other types elsewhere
pub fn dev_ino(st: &rustix::fs::Stat) -> (u64, u64) {
    (st.st_dev as u64, st.st_ino as u64)
}

/// A file written whole and renamed over whatever regular file has its name
/// (`pdftomarkdown --furniture-out`). Its folder is opened by [`ReplaceFile::reserve`], without
/// following a symbolic link, and that descriptor is held until the rename: the temporary file
/// is created in it (`.NAME.PID.furniture.part`, `O_CREAT | O_EXCL | O_NOFOLLOW`, mode 0600), synced and
/// renamed over the name in it (`renameat`), so a folder moved or swapped meanwhile is never
/// written through. Only a temporary file this created is ever removed: a name already taken
/// fails the create and is left alone. A name that is a symbolic link, a folder or any other
/// non-regular file is refused.
pub struct ReplaceFile {
    parent: OwnedFd,
    name: std::ffi::OsString,
    shown: String,
    /// the staged temporary file, once created by this process (removed unless committed)
    staged: Option<std::ffi::OsString>,
}

impl ReplaceFile {
    /// Opens the folder of `path` (no symbolic link on the way) and checks the name: absent, or
    /// a regular file.
    pub fn reserve(path: &Path) -> Result<ReplaceFile, String> {
        let (parent, name) = open_parent(path, "must end in a file name")?;
        let shown = path.display().to_string();
        match rustix::fs::statat(&parent, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) if rustix::fs::FileType::from_raw_mode(st.st_mode) == rustix::fs::FileType::RegularFile => {}
            Ok(_) => return Err(format!("{shown} is not a regular file")),
            Err(Errno::NOENT) => {}
            Err(e) => return Err(err(&format!("checking {shown}"), e)),
        }
        Ok(ReplaceFile { parent, name, shown, staged: None })
    }

    /// Where the file lands (see [`DestKey`]).
    pub fn key(&self) -> Result<DestKey, String> {
        key_of(&self.parent, self.name.clone())
    }

    /// Whether the folder holding the file is `dir` (device, inode) or inside it: its folder
    /// and each folder above it, walking `..` from the held descriptor up to the root.
    pub fn within(&self, dir: (u64, u64)) -> Result<bool, String> {
        let flags = traversal_flags();
        let mut fd =
            rustix::fs::openat(&self.parent, ".", flags, Mode::empty()).map_err(|e| err("checking the parent", e))?;
        let mut last = None;
        // a path is far shorter than this many folders deep
        for _ in 0..4096 {
            let here = dev_ino(&rustix::fs::fstat(&fd).map_err(|e| err("checking the parent", e))?);
            if here == dir {
                return Ok(true);
            }
            if last == Some(here) {
                return Ok(false);
            }
            last = Some(here);
            fd = rustix::fs::openat(&fd, "..", flags, Mode::empty()).map_err(|e| err("checking the parent", e))?;
        }
        Err("the folder is too deep to check".into())
    }

    /// (device, inode) of what has the name now, if anything.
    pub fn existing(&self) -> Option<(u64, u64)> {
        rustix::fs::statat(&self.parent, &self.name, AtFlags::SYMLINK_NOFOLLOW).ok().map(|st| dev_ino(&st))
    }

    /// Where the staged file lands before the rename (see [`DestKey`]): nothing else may be
    /// written there.
    pub fn staging_key(&self) -> Result<DestKey, String> {
        key_of(&self.parent, self.staging_name())
    }

    /// The temporary name this process stages under.
    pub fn staging_name(&self) -> std::ffi::OsString {
        let mut tmp = std::ffi::OsString::from(".");
        tmp.push(&self.name);
        tmp.push(format!(".{}.furniture.part", std::process::id()));
        tmp
    }

    /// Writes `data` to the temporary file and syncs it; the name is unchanged until
    /// [`ReplaceFile::commit`]. Nothing of this call is left behind when it fails.
    pub fn stage(&mut self, data: &[u8]) -> Result<(), String> {
        if self.staged.is_some() {
            return Err(format!("{} is already staged", self.shown));
        }
        let tmp = self.staging_name();
        let fd = rustix::fs::openat(
            &self.parent,
            &tmp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(|e| err(&format!("creating {}", self.shown), e))?;
        // created by this call: from here on it is ours to remove
        self.staged = Some(tmp);
        let mut f = std::fs::File::from(fd);
        f.write_all(data).and_then(|()| f.sync_all()).map_err(|e| format!("writing {}: {e}", self.shown))
    }

    /// Renames the staged file over the name, in the folder opened by `reserve`.
    pub fn commit(mut self) -> Result<(), String> {
        let Some(tmp) = self.staged.take() else { return Err(format!("{} was not staged", self.shown)) };
        let renamed = rustix::fs::renameat(&self.parent, &tmp, &self.parent, &self.name)
            .map_err(|e| err(&format!("renaming to {}", self.shown), e));
        if renamed.is_err() {
            let _ = rustix::fs::unlinkat(&self.parent, &tmp, AtFlags::empty());
            return renamed;
        }
        rustix::fs::fsync(&self.parent).map_err(|e| err(&format!("syncing {}", self.shown), e))
    }
}

impl Drop for ReplaceFile {
    /// A staged, uncommitted file is removed (only one this process created).
    fn drop(&mut self) {
        if let Some(tmp) = self.staged.take() {
            let _ = rustix::fs::unlinkat(&self.parent, &tmp, AtFlags::empty());
        }
    }
}

/// `manifest.jsonl`, or an image path of the layout (`page-0012/image-003.webp`; see
/// [`super::layout::valid_rel`]).
pub fn valid_name(name: &str) -> bool {
    name == super::manifest::NAME || super::layout::valid_rel(name)
}

/// An image id as pdftotext and the converter make them: `p<page>.<n>` or `p<page>.g<n>`.
pub fn valid_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix('p') else { return false };
    let Some((page, n)) = rest.split_once('.') else { return false };
    let n = n.strip_prefix('g').unwrap_or(n);
    let digits = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0')
    };
    digits(page, 9) && digits(n, 6)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_only_from_ids() {
        for ok in ["page-0001/image-001.webp", "page-0003/figure-012.svg", "manifest.jsonl"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in [
            "p1.1.webp",
            "p1.1",
            "p0.1.webp",
            "p1.01.webp",
            "p1.1.exe",
            "../p1.1.webp",
            "p1.1.webp/x",
            "p1.g.svg",
            "p1234567890.1.png",
            "p1.1234567.png",
            "q1.1.png",
            "p1.1.webp\n",
            ".p1.1.webp",
            "page-0001",
            "page-0001/",
            "/page-0001/image-001.webp",
            "page-0001//image-001.webp",
            "manifest.jsonl/x",
            "manifest.json",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn page_folders_are_private_and_removed() {
        use std::os::unix::fs::PermissionsExt;
        let base =
            std::env::temp_dir().canonicalize().unwrap().join(format!("doppler-outdir-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("out");
        let mut d = OutDir::create(&dir).unwrap();
        d.write("page-0001/image-001.webp", b"a").unwrap();
        d.write("page-0002/figure-001.svg", b"b").unwrap();
        // back to a page folder made earlier
        d.write("page-0001/image-002.webp", b"c").unwrap();
        assert!(d.write("page-0001/image-001.webp", b"again").is_err(), "never replaces");
        assert!(d.write("../x/image-001.webp", b"x").is_err());
        d.write("manifest.jsonl", b"{}").unwrap();
        d.sync().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("page-0001")), 0o700);
        assert_eq!(mode(&dir.join("page-0001/image-002.webp")), 0o600);
        assert_eq!(std::fs::read(dir.join("page-0001/image-002.webp")).unwrap(), b"c");
        // a page folder that something else made first is refused
        std::fs::create_dir(dir.join("page-0003")).unwrap();
        assert!(d.write("page-0003/image-001.webp", b"x").is_err());
        std::fs::remove_dir(dir.join("page-0003")).unwrap();
        // a symbolic link planted as a page folder is not followed
        std::os::unix::fs::symlink(&base, dir.join("page-0004")).unwrap();
        assert!(d.write("page-0004/image-001.webp", b"x").is_err());
        std::fs::remove_file(dir.join("page-0004")).unwrap();
        d.remove().unwrap();
        assert!(!dir.exists());
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn new_file_is_confined_and_never_replaces() {
        let base =
            std::env::temp_dir().canonicalize().unwrap().join(format!("doppler-outdir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("link")).unwrap();
        // a symbolic link in the parent path, or as the file itself
        assert!(NewFile::reserve(&base.join("link/p.plan")).is_err());
        assert!(NewFile::reserve(&base.join("link/../real/p.plan")).is_err());
        std::os::unix::fs::symlink(base.join("outside/x"), base.join("real/leaf")).unwrap();
        assert!(NewFile::reserve(&base.join("real/leaf")).is_err());
        assert!(NewFile::reserve(&base.join("absent/p.plan")).is_err());
        assert!(NewFile::reserve(&base.join("real/..")).is_err());
        let f = NewFile::reserve(&base.join("real/p.plan")).unwrap();
        // made by something else meanwhile: kept, and the write fails without leaving a part file
        let g = NewFile::reserve(&base.join("real/q.plan")).unwrap();
        std::fs::write(base.join("real/q.plan"), b"other").unwrap();
        assert!(g.write(b"plan").is_err());
        assert_eq!(std::fs::read(base.join("real/q.plan")).unwrap(), b"other");
        f.write(b"plan").unwrap();
        assert_eq!(std::fs::read(base.join("real/p.plan")).unwrap(), b"plan");
        let mut names: Vec<String> = std::fs::read_dir(base.join("real"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["leaf", "p.plan", "q.plan"]);
        assert_eq!(std::fs::read_dir(base.join("outside")).unwrap().count(), 0);
        std::fs::remove_dir_all(&base).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn replace_file_is_confined_and_replaces_only_a_regular_file() {
        let base =
            std::env::temp_dir().canonicalize().unwrap().join(format!("doppler-replace-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("real/sub")).unwrap();
        std::fs::create_dir_all(base.join("outside")).unwrap();
        std::os::unix::fs::symlink(base.join("outside"), base.join("link")).unwrap();
        // a symbolic link in the parent path, a link, a folder or a missing folder as the file
        assert!(ReplaceFile::reserve(&base.join("link/f.jsonl")).is_err());
        assert!(ReplaceFile::reserve(&base.join("link/../real/f.jsonl")).is_err());
        std::os::unix::fs::symlink(base.join("outside/x"), base.join("real/leaf")).unwrap();
        assert!(ReplaceFile::reserve(&base.join("real/leaf")).is_err());
        assert!(ReplaceFile::reserve(&base.join("real/sub")).is_err());
        assert!(ReplaceFile::reserve(&base.join("absent/f.jsonl")).is_err());
        assert!(ReplaceFile::reserve(&base.join("real/..")).is_err());
        // an existing regular file is replaced; the result is private
        std::fs::write(base.join("real/f.jsonl"), b"old").unwrap();
        let mut f = ReplaceFile::reserve(&base.join("real/sub/../f.jsonl")).unwrap();
        assert_eq!(f.key().unwrap(), dest_key(&base.join("real/f.jsonl")).unwrap());
        assert_ne!(f.key().unwrap(), dest_key(&base.join("real/sub/f.jsonl")).unwrap());
        f.stage(b"new").unwrap();
        assert_eq!(std::fs::read(base.join("real/f.jsonl")).unwrap(), b"old");
        f.commit().unwrap();
        assert_eq!(std::fs::read(base.join("real/f.jsonl")).unwrap(), b"new");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(base.join("real/f.jsonl")).unwrap().permissions().mode() & 0o777, 0o600);
        // staged but not committed: nothing is left, the old file stands
        let mut g = ReplaceFile::reserve(&base.join("real/f.jsonl")).unwrap();
        g.stage(b"dropped").unwrap();
        drop(g);
        assert_eq!(std::fs::read(base.join("real/f.jsonl")).unwrap(), b"new");
        assert_eq!(names(&base.join("real")), ["f.jsonl", "leaf", "sub"]);
        assert_eq!(std::fs::read_dir(base.join("outside")).unwrap().count(), 0);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_taken_staging_name_is_never_removed() {
        let base =
            std::env::temp_dir().canonicalize().unwrap().join(format!("doppler-replace-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let mut f = ReplaceFile::reserve(&base.join("f.jsonl")).unwrap();
        // something else holds the staging name (the input, say): the create fails and the file
        // stays, whether the stage fails, the file is dropped or a commit is tried
        let taken = base.join(f.staging_name());
        std::fs::write(&taken, b"%PDF someone else's").unwrap();
        assert!(f.stage(b"data").is_err());
        assert_eq!(std::fs::read(&taken).unwrap(), b"%PDF someone else's");
        assert!(f.commit().is_err());
        assert_eq!(std::fs::read(&taken).unwrap(), b"%PDF someone else's");
        let g = ReplaceFile::reserve(&base.join("f.jsonl")).unwrap();
        drop(g);
        assert_eq!(std::fs::read(&taken).unwrap(), b"%PDF someone else's");
        assert!(!base.join("f.jsonl").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
