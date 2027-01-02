//! The install's loose files: one index of every file under the install folder, `Data\` and
//! `Data\<locale>\`, which a file open that may take a copy on disk asks before the archives.
//!
//! 12340 builds the index on the first such open (`0x424780` -> `0x424690`): the install folder,
//! then `Data\`, then `Data\<locale>\`, each walked to the bottom (`0x424610`, `0x424280`). Each
//! walk leaves out every folder named `.svn`, in any case (`0x4242e3`), and a folder
//! directly in it named exactly `Data`, in that case only (`0x42430f`-`0x424332`, a byte compare
//! with `Data\`). A path two of them hold is the earlier one's, and the key is the path below its
//! folder, hashed without regard to case (`0x425da0`, upper-cased a byte at a time). An open that
//! allows the disk asks the index by the whole path it was given (flag 1 at `0x424837`-
//! `0x424a62`); only when the index lacks it does the archive chain answer (`0x424a8f`). An
//! absolute name (`\\…` or `X:…`) skips the index (`0x4247c9`-`0x4247dc` -> `0x421cc0`): the
//! install folder, `Data\` and `Data\<locale>\` are probed on disk in a fixed order before the
//! archives, and a folder where `Data\` or the locale folder should hold the file fails the open
//! (see [`find_absolute`]). Nothing in the index is checked against a signature.
//!
//! The index is dropped, to be built again by the next open, when the locale folder is set at
//! startup (`0x406988`), whenever the client itself adds a file to the install or deletes one (the
//! two flat `SavedVariables.lua` files, `0x527350`; an addon's saved variables, `0x5f5ab9`;
//! `AddOns.txt`, `0x5f782a`), and after the login screen moves the loose Blizzard folders away
//! (`0x5f4e27`). A file added in between stays unseen until then, as in 12340. Overwriting a file
//! that is there already drops nothing: the index holds paths, not contents.
//!
//! The index here reads the install's folders and only reads them. Outside the drop-in build,
//! which is the only one that moves the loose Blizzard folders ([`blizzard_interface_folders`]),
//! the index leaves out exactly what that move would take, so every build sees what 12340 sees
//! after its own move. A capture run (`$WOW_CAPTURE`) has no loose files, so a modified install
//! changes no capture; nor has a test that names no folder ([`lay`]).
//!
//! Deviations: a loose `<name>.bz` or `<name>.MPQ` is not indexed. 12340 indexes them under
//! `<name>` and reads them as a compressed file or a one-file archive (`0x4243b7`-`0x4243cd`);
//! here they answer nothing, so `<name>` comes from the next folder or the archives. In both, the
//! name with its extension finds nothing. A folder linked into itself is walked once. A lookup takes
//! `/` for `\`, where 12340's index does not (see [`key_of`] and `docs/DEVIATIONS.md`, "File
//! names"). An absolute name with a `..` part finds nothing on disk (see [`find_absolute`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::Mutex;

#[cfg(not(test))]
use benilla_assets::LockRecover;
use bevy::prelude::*;

/// One folder the index walks, with the folders below it that it leaves out, as index keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    dir: PathBuf,
    skip: Vec<String>,
}

/// Every file of the walked folders by its index key, the earliest folder's where two hold the
/// same path.
#[derive(Debug, Default)]
pub(crate) struct LooseIndex {
    roots: Vec<PathBuf>,
    /// The key, and which root holds it under which spelling.
    files: HashMap<String, (usize, Box<str>)>,
}

impl LooseIndex {
    /// Walk `roots` in their order.
    pub(crate) fn build(roots: &[Root]) -> Self {
        let mut index = Self {
            roots: roots.iter().map(|r| r.dir.clone()).collect(),
            files: HashMap::new(),
        };
        for (at, root) in roots.iter().enumerate() {
            let real = root.dir.canonicalize().unwrap_or_else(|_| root.dir.clone());
            index.walk(at, root, &root.dir, "", &real, &mut Vec::new());
        }
        index
    }

    /// Walk `dir`, `rel` below its root. `real` is `dir` with its links resolved, and `links` the
    /// `real` of every folder a link led out of on the way here.
    fn walk(
        &mut self,
        at: usize,
        root: &Root,
        dir: &Path,
        rel: &str,
        real: &Path,
        links: &mut Vec<PathBuf>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        // Sorted, so that two names one key apart (`a.blp`, `A.blp`) resolve the same on every run.
        let mut entries: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                Some((
                    e.file_name().into_string().ok()?,
                    e.path(),
                    e.file_type().ok()?,
                ))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, path, kind) in entries {
            // The listing tells a file from a folder; only a link costs a look of its own.
            let link = kind.is_symlink();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}\\{name}")
            };
            if kind.is_dir() || (link && path.is_dir()) {
                // `.svn` in any case, at any depth (`0x4242e3`); `Data` in this case only, directly
                // in the walked folder, in each of the three walks (`0x428730`, a byte compare).
                if name.eq_ignore_ascii_case(".svn")
                    || (rel.is_empty() && name == "Data")
                    || root.skip.contains(&key_of(&child))
                {
                    continue;
                }
                if !link {
                    self.walk(at, root, &path, &child, &real.join(&name), links);
                    continue;
                }
                // A link back to a folder this walk is inside of is not followed.
                let Ok(target) = path.canonicalize() else {
                    continue;
                };
                links.push(real.to_path_buf());
                if !links.iter().any(|from| from.starts_with(&target)) {
                    self.walk(at, root, &path, &child, &target, links);
                }
                links.pop();
            } else if kind.is_file() || (link && path.is_file()) {
                if is_packed(&name) {
                    continue;
                }
                self.files
                    .entry(key_of(&child))
                    .or_insert_with(|| (at, child.into_boxed_str()));
            }
        }
    }

    /// The file on disk for `path`, a path below the walked folders with `\` or `/`.
    pub(crate) fn find(&self, path: &str) -> Option<PathBuf> {
        let key = lookup_key(path)?;
        let (at, rel) = self.files.get(&key)?;
        let mut file = self.roots[*at].clone();
        file.extend(rel.split('\\'));
        Some(file)
    }

    /// How many files it holds.
    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.files.len()
    }
}

/// A loose file 12340 reads packed: its last extension, in any case, is `.bz` (compressed) or
/// `.MPQ` (a one-file archive) (`0x428620`, `0x428780` with `0x9e4f94`, `0x9e4f8c`).
fn is_packed(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("bz") || ext.eq_ignore_ascii_case("mpq"))
}

/// An index key: `\`-separated, lower case, as the index hashes without regard to case.
///
/// Deviation: `/` is taken for `\`. 12340's index keeps a `/` as it is (`0x430600` ->
/// `0x425da0` -> `0x88b68d` upper-case a-z only), so a name written with `/` misses the disk copy
/// and only the archives, whose hash folds `/` (`0x42c28b`-`0x42c28f`), answer it. Benilla runs
/// on several platforms and takes both everywhere (`docs/DEVIATIONS.md`, "File names").
fn key_of(rel: &str) -> String {
    rel.replace('/', "\\").to_ascii_lowercase()
}

/// The key a lookup of `path` asks for, or `None` for a path that can name nothing in the index:
/// empty, absolute, or with an empty, `.` or `..` part.
fn lookup_key(path: &str) -> Option<String> {
    let key = key_of(path);
    let bad = key.is_empty()
        || key
            .split('\\')
            .any(|c| c.is_empty() || c == "." || c == "..")
        || key.as_bytes().get(1) == Some(&b':');
    (!bad).then_some(key)
}

/// The folders the login screen of the drop-in build moves to `<folder>.old` at every glue resume
/// (`0x5f4d90`, `0x5f4d00`): `Interface\GlueXML`, `Interface\FrameXML`, and each
/// `Interface\AddOns\Blizzard*` folder that holds its own `<name>.toc`, of those that are there.
pub(crate) fn blizzard_interface_folders(interface: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = ["GlueXML", "FrameXML"]
        .iter()
        .map(|sub| interface.join(sub))
        .filter(|dir| dir.is_dir())
        .collect();
    let addons = interface.join("AddOns");
    let Ok(entries) = std::fs::read_dir(&addons) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.to_ascii_lowercase().starts_with("blizzard")
            && path.join(format!("{name}.toc")).is_file()
        {
            found.push(path);
        }
    }
    found
}

/// The three folders of an install whose `Data` folder is `data`, in 12340's order: the install
/// folder, `Data\`, and `Data\<locale>\` when there is a locale. Each walk leaves out a folder
/// directly in it named exactly `Data`. Outside the drop-in build the install folder also leaves
/// out what [`blizzard_interface_folders`] names.
pub(crate) fn install_roots(
    install: &Path,
    data: &Path,
    locale: Option<&str>,
    drop_in: bool,
) -> Vec<Root> {
    let mut skip = Vec::new();
    if !drop_in {
        for dir in blizzard_interface_folders(&install.join("Interface")) {
            if let Some(rel) = dir.strip_prefix(install).ok().and_then(Path::to_str) {
                skip.push(key_of(&rel.replace(std::path::MAIN_SEPARATOR, "\\")));
            }
        }
    }
    let mut roots = vec![
        Root {
            dir: install.to_path_buf(),
            skip,
        },
        Root {
            dir: data.to_path_buf(),
            skip: Vec::new(),
        },
    ];
    if let Some(locale) = locale {
        roots.push(Root {
            dir: data.join(locale),
            skip: Vec::new(),
        });
    }
    roots
}

/// The folders this process indexes: none in a capture run or without an install, else the
/// install's, as `read_loose` has read them: the install is the folder `Data` sits in.
#[cfg(not(test))]
fn process_roots() -> Vec<Root> {
    if std::env::var_os("WOW_CAPTURE").is_some() {
        return Vec::new();
    }
    let Some(data) = benilla_formats::wow_data() else {
        return Vec::new();
    };
    let Some(install) = data.parent().map(Path::to_path_buf) else {
        return Vec::new();
    };
    let locale = benilla_formats::data_locale(&data).ok();
    install_roots(
        &install,
        &data,
        locale.as_deref(),
        benilla_formats::drop_in_install().is_some(),
    )
}

/// The process's index, `None` while dropped.
#[cfg(not(test))]
static INDEX: Mutex<Option<Arc<LooseIndex>>> = Mutex::new(None);

/// The index as it stands, built now when it was dropped.
#[cfg(not(test))]
fn current() -> Arc<LooseIndex> {
    let mut slot = INDEX.lock_recover();
    if let Some(index) = slot.as_ref() {
        return index.clone();
    }
    let start = std::time::Instant::now();
    let index = Arc::new(LooseIndex::build(&process_roots()));
    debug!(
        "loose files: {} indexed in {:.1} ms",
        index.files.len(),
        start.elapsed().as_secs_f32() * 1000.0
    );
    *slot = Some(index.clone());
    index
}

/// Drop the index, which the next open builds again.
#[cfg(not(test))]
pub(crate) fn drop_index() {
    INDEX.lock_recover().take();
}

#[cfg(test)]
thread_local! {
    /// A test's folders ([`lay`]) and the index built over them, per test thread.
    static TEST: std::cell::RefCell<(Vec<Root>, Option<Arc<LooseIndex>>)> =
        const { std::cell::RefCell::new((Vec::new(), None)) };
}

/// The test thread's index over the folders it laid, none unless it laid some.
#[cfg(test)]
fn current() -> Arc<LooseIndex> {
    TEST.with(|t| {
        let mut t = t.borrow_mut();
        if t.1.is_none() {
            t.1 = Some(Arc::new(LooseIndex::build(&t.0)));
        }
        t.1.clone().unwrap_or_default()
    })
}

/// Drop the test thread's index.
#[cfg(test)]
pub(crate) fn drop_index() {
    TEST.with(|t| t.borrow_mut().1 = None);
}

/// Whether the test thread's index is built: a drop clears it.
#[cfg(test)]
pub(crate) fn is_built() -> bool {
    TEST.with(|t| t.borrow().1.is_some())
}

/// Index `roots` on this test thread until the guard drops.
#[cfg(test)]
pub(crate) fn lay(roots: Vec<Root>) -> TestGuard {
    TEST.with(|t| *t.borrow_mut() = (roots, None));
    TestGuard
}

/// Index the folders of the install that the tests run with (`WOW_DATA`), as a game run without
/// `WOW_CAPTURE` does, on this test thread until the guard drops: for a test of a reader that
/// needs the stock install's own loose files, such as its movies and credits.
#[cfg(test)]
pub(crate) fn lay_install() -> TestGuard {
    let roots = benilla_formats::wow_data()
        .and_then(|data| {
            let install = data.parent()?.to_path_buf();
            let locale = benilla_formats::data_locale(&data).ok();
            Some(install_roots(
                &install,
                &data,
                locale.as_deref(),
                benilla_formats::drop_in_install().is_some(),
            ))
        })
        .unwrap_or_default();
    lay(roots)
}

/// Clears the test thread's folders on drop.
#[cfg(test)]
pub(crate) struct TestGuard;

#[cfg(test)]
impl Drop for TestGuard {
    fn drop(&mut self) {
        TEST.with(|t| *t.borrow_mut() = (Vec::new(), None));
    }
}

/// Whether 12340 takes `path` for an absolute name and skips the index: `\\…` or `X:…`
/// (`0x4247c9`-`0x4247dc`), here with `/` taken for `\`. A name with one leading separator, such
/// as `/home/…`, is no absolute name: it goes to the index, as `\x` does in 12340, where no key
/// starts with a separator, so the archives answer it.
fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    let sep = |c: Option<&u8>| matches!(c, Some(b'\\' | b'/'));
    (sep(b.first()) && sep(b.get(1))) || b.get(1) == Some(&b':')
}

/// The folders an absolute name is probed in, as [`process_roots`] gives them: the install folder
/// (with the folders the index leaves out), `Data\`, then `Data\<locale>\`. None in a capture run
/// or without an install.
#[cfg(not(test))]
fn absolute_roots() -> Vec<Root> {
    process_roots()
}

#[cfg(test)]
fn absolute_roots() -> Vec<Root> {
    TEST.with(|t| t.borrow().0.clone())
}

/// What one probe of `0x421cc0` finds: `0x4271d0` asks the file layer for the name's attributes
/// (`0x454cf0`, `GetFileAttributesExA`), and the byte at `+0x34` tells a file from a folder
/// (`0x454dec`, bit `0x20` of `0x427c70`: normal, or no folder).
#[derive(Debug)]
enum Probe {
    File(PathBuf),
    Folder,
    Missing,
}

/// Whether a part of a name is the folder above, so that an absolute name holding it is refused
/// (see [`find_absolute`]): `..` alone. Windows reads a part as the folder above only when it is
/// `..` as written, before it trims anything (Microsoft's "File path formats on Windows systems",
/// Path normalization: relative components are evaluated, then characters are trimmed), so a part
/// that trims to nothing (`.. `, `...` last) stays in its folder, and `...` or more before a
/// separator is a plain name; leading spaces are never trimmed (` ..`). [`windows_parts`] makes no
/// other part `..`, so on every host only `..` could leave the install.
fn climbs(part: &str) -> bool {
    part == ".."
}

/// The parts of `name` as Windows reads them when it turns a name into a path
/// (`GetFullPathNameA`, which every file call does first): empty parts and `.` parts fold away,
/// a part before a separator loses one trailing dot (`Sub.\x` is `Sub\x`) unless it is three dots
/// or more, which Windows keeps as a name, and the last part, when
/// the name doesn't end in a separator, loses all its trailing dots and spaces (`x.avi. ` is
/// `x.avi`). 12340 hands each probe to Windows so (`0x421cc0` -> `0x4271d0` -> `0x454cf0`,
/// `GetFileAttributesExA`); here the same parts are asked on every platform. A `..` part
/// ([`climbs`]) is refused before any probe.
fn windows_parts(name: &str) -> Vec<&str> {
    let raw: Vec<&str> = name.split(['\\', '/']).collect();
    let last = raw.len() - 1;
    raw.iter()
        .enumerate()
        .map(|(i, &p)| {
            if i == last {
                p.trim_end_matches(['.', ' '])
            } else if p.len() >= 3 && p.bytes().all(|b| b == b'.') {
                p
            } else {
                p.strip_suffix('.').unwrap_or(p)
            }
        })
        .filter(|p| !p.is_empty())
        .collect()
}

/// `name` glued onto `root`'s folder, as `0x421cc0` glues it (`0x428670`, `0x4286c0`), its parts
/// read as Windows reads them ([`windows_parts`]) and each matched without regard to case, as
/// Windows matches them. A part holding `:` (the drive of `C:\x`) is a name Windows refuses
/// mid-path, so it finds nothing; so does a path under a folder the index leaves out, which 12340
/// has moved away by then.
///
/// The parts are folded here once, as Windows folds them once for 12340, so the folder they are
/// joined to must keep the host from folding them again: on Windows a probe goes below
/// [`verbatim`]'s form of the folder.
fn probe(root: &Root, name: &str) -> Probe {
    let parts = windows_parts(name);
    if parts.iter().any(|p| p.contains(':')) {
        return Probe::Missing;
    }
    let key = key_of(&parts.join("\\"));
    if root
        .skip
        .iter()
        .any(|s| key == *s || key.starts_with(&format!("{s}\\")))
    {
        return Probe::Missing;
    }
    let Some(mut at) = verbatim(&root.dir) else {
        return Probe::Missing;
    };
    for part in parts {
        let exact = at.join(part);
        at = if exact.exists() {
            exact
        } else {
            let found = std::fs::read_dir(&at).ok().and_then(|entries| {
                entries.flatten().find(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(part))
                })
            });
            match found {
                Some(entry) => entry.path(),
                None => return Probe::Missing,
            }
        };
    }
    if at.is_file() {
        Probe::File(at)
    } else if at.is_dir() {
        Probe::Folder
    } else {
        Probe::Missing
    }
}

/// `dir` in the form below which the host takes each name as it is given. On Windows that is the
/// `\\?\` form ([`std::fs::canonicalize`]), which skips Windows's own fold of the names below
/// it, so a probe's parts, already folded by [`windows_parts`], are not folded a second time
/// (`b..\` is `b.`, as 12340 gets it, and not `b`). Other hosts never fold a name. `None` when
/// the folder is gone.
///
/// Where `canonicalize` fails on a folder that is there (a volume with no drive-letter name, as
/// some RAM disks and user-mode file systems are), the folder's [`std::path::absolute`] form is
/// put in the `\\?\` form by [`extended_length`], so an absolute name still finds its file. A
/// folder whose name is not UTF-8 is then taken as it is (Windows folds its parts once more).
#[cfg(windows)]
fn verbatim(dir: &Path) -> Option<PathBuf> {
    if let Ok(real) = std::fs::canonicalize(dir) {
        return Some(real);
    }
    if !dir.is_dir() {
        return None;
    }
    let abs = std::path::absolute(dir).ok()?;
    Some(match abs.to_str() {
        Some(s) => PathBuf::from(extended_length(s)),
        None => abs,
    })
}

/// A whole Windows path `abs` (as [`std::path::absolute`] gives it) in the `\\?\` form: `C:\x`
/// is `\\?\C:\x`, `\\server\share\x` is `\\?\UNC\server\share\x`, `\\.\` becomes
/// `\\?\`, and a path already in the form stays. `/` becomes `\`, which is the only separator
/// below `\\?\`. A pure string function, so its tests run on every host.
#[cfg_attr(not(windows), allow(dead_code))]
fn extended_length(abs: &str) -> String {
    let abs = abs.replace('/', "\\");
    if abs.starts_with(r"\\?\") {
        abs
    } else if let Some(rest) = abs.strip_prefix(r"\\.\") {
        format!(r"\\?\{rest}")
    } else if let Some(rest) = abs.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{rest}")
    } else {
        format!(r"\\?\{abs}")
    }
}

#[cfg(not(windows))]
fn verbatim(dir: &Path) -> Option<PathBuf> {
    Some(dir.to_path_buf())
}

/// What the disk answers an open that allows it.
#[derive(Debug)]
enum Disk {
    /// This file.
    File(PathBuf),
    /// Nothing: the archives answer.
    Miss,
    /// The open fails, and the archives are not asked.
    Refuse,
}

/// The disk's answer to an absolute name, by `0x421cc0`'s probes in their order, `I` being the
/// install folder (`0xb32360`, set at startup from the program's folder, `0x402b20` -> `0x421a80`):
///
/// 1. `I` + the whole name (`0x421ccf`-`0x421cfb`): a file answers; a folder or nothing goes on.
/// 2. `I` + the part after the last `\` (`0x421d01`-`0x421d47`), when there is a `\`: the same.
/// 3. `I` + `Data\` + the name (`0x421d4d`-`0x421d82`): a file answers; a folder fails the open.
/// 4. The same + `.bz` (`0x421d9d`-`0x421dbe`): a compressed file answers; a folder fails the open.
/// 5. `Data\` + the name, then + `.bz`, from the working folder (`0x421dd9`-`0x421e32`): a file
///    answers; a folder goes on. Startup made the install folder the working folder (`0x402b62` ->
///    `0x461db0` -> `0x454a50`, `SetCurrentDirectoryA`), so these are the two files 3 and 4 just
///    found missing, and they are not asked again here.
/// 6. `I` + `Data\` + the name + `.MPQ` (`0x421e49`-`0x421e8a`): a one-file archive answers; a
///    folder fails the open.
/// 7. `I` + `Data\<locale>\` + the name (`0x421ea5`-`0x421ee3`), when there is a locale: a file
///    answers; a folder fails the open.
///
/// Then the archives answer (`0x421efa`-`0x421f10`). The name is never opened as it is, so on every
/// platform it finds a file inside the install or none.
///
/// Deviations: the part after the last `\` or `/`, as both are taken (`docs/DEVIATIONS.md`, "File
/// names"); 12340 looks for the last `\` only (`0x42e5d0` with `0x5c`). A name with a `..` part
/// ([`climbs`]) finds nothing on disk: 12340 glues it on unchecked
/// (`0x421cc0` -> `0x433650` -> `GetFileAttributesExA`), so Windows folds `<install>\C:\..\..\x`
/// to a file outside the install; here no name from Lua leaves it, on any host (the same
/// section). Any other part, made of dots and spaces or not, is a plain name, as in 12340. A
/// packed file that 4 or 6 finds is passed over, as the index passes it over (see the module's deviations): the next probe answers.
fn find_absolute(path: &str) -> Disk {
    if path.split(['\\', '/']).any(climbs) {
        return Disk::Miss;
    }
    let roots = absolute_roots();
    let Some(install) = roots.first() else {
        return Disk::Miss;
    };
    if let Probe::File(file) = probe(install, path) {
        return Disk::File(file);
    }
    if let Some((_, last)) = path.rsplit_once(['\\', '/']) {
        if let Probe::File(file) = probe(install, last) {
            return Disk::File(file);
        }
    }
    if let Some(data) = roots.get(1) {
        match probe(data, path) {
            Probe::File(file) => return Disk::File(file),
            Probe::Folder => return Disk::Refuse,
            Probe::Missing => {}
        }
        for packed in [format!("{path}.bz"), format!("{path}.MPQ")] {
            if let Probe::Folder = probe(data, &packed) {
                return Disk::Refuse;
            }
        }
    }
    if let Some(locale) = roots.get(2) {
        match probe(locale, path) {
            Probe::File(file) => return Disk::File(file),
            Probe::Folder => return Disk::Refuse,
            Probe::Missing => {}
        }
    }
    Disk::Miss
}

/// The bytes for `path` as an open that allows the disk reads it (`0x424780`): the loose file, a
/// path below the install's folders through the index or an absolute name through
/// [`find_absolute`]; else what `archives` reads. `None` when the open fails: nothing anywhere, or
/// an absolute name whose probe met a folder, which the archives are not asked about.
pub(crate) fn read_or_archives(
    path: &str,
    archives: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let disk = if is_absolute(path) {
        find_absolute(path)
    } else {
        current().find(path).map_or(Disk::Miss, Disk::File)
    };
    match disk {
        Disk::File(file) => match std::fs::read(&file) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                warn!("loose files: {} — {e}", file.display());
                archives()
            }
        },
        Disk::Miss => archives(),
        Disk::Refuse => {
            debug!("loose files: {path} meets a folder, so the open fails");
            None
        }
    }
}

/// The bytes of the loose file for `path` alone ([`read_or_archives`] with no archives).
pub(crate) fn read(path: &str) -> Option<Vec<u8>> {
    read_or_archives(path, || None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch install: `Data\`, `Data\enUS\`, each file written with its own bytes.
    struct Install(PathBuf);

    impl Install {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "benilla-loose-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("Data").join("enUS")).unwrap();
            Self(dir)
        }

        fn put(&self, rel: &str, bytes: &[u8]) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        fn roots(&self, drop_in: bool) -> Vec<Root> {
            install_roots(&self.0, &self.0.join("Data"), Some("enUS"), drop_in)
        }
    }

    impl Drop for Install {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The install folder answers before `Data\`, and `Data\` before `Data\enUS\`, as the three
    /// walks fill the index in that order and keep a path's first holder (`0x424690`, `0x424280`).
    #[test]
    fn an_earlier_folder_wins_a_path_two_hold() {
        let i = Install::new("order");
        i.put(r"Interface/Icons/Gem2.blp", b"install");
        i.put(r"Data/Interface/Icons/Gem2.blp", b"data");
        i.put(r"Data/enUS/Interface/Icons/Gem2.blp", b"locale");
        i.put(r"Data/Interface/Icons/Gem3.blp", b"data");
        i.put(r"Data/enUS/Interface/Icons/Gem3.blp", b"locale");
        i.put(r"Data/enUS/Interface/Icons/Gem4.blp", b"locale");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"Interface\Icons\Gem2.blp").unwrap(), b"install");
        assert_eq!(read(r"Interface\Icons\Gem3.blp").unwrap(), b"data");
        assert_eq!(read(r"Interface\Icons\Gem4.blp").unwrap(), b"locale");
        assert_eq!(read(r"Interface\Icons\Gem5.blp"), None);
    }

    /// A lookup ignores case, whatever the case on disk.
    #[test]
    fn a_lookup_ignores_case() {
        let i = Install::new("case");
        i.put(r"Interface/Icons/zzCASE.blp", b"x");
        i.put(r"WTF/DefaultBindings.wtf", b"bind");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"interface\icons\ZZcase.BLP").unwrap(), b"x");
        assert_eq!(read(r"wtf\defaultbindings.WTF").unwrap(), b"bind");
    }

    /// A lookup takes `/` and `\` alike, mixed too: a deviation (`docs/DEVIATIONS.md`, "File
    /// names"); 12340's index answers only `\`.
    #[test]
    fn a_lookup_takes_either_separator() {
        let i = Install::new("sep");
        i.put(r"Interface/Icons/Sep.blp", b"x");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"Interface\Icons\Sep.blp").unwrap(), b"x");
        assert_eq!(read("Interface/Icons/Sep.blp").unwrap(), b"x");
        assert_eq!(read(r"Interface/Icons\Sep.blp").unwrap(), b"x");
    }

    /// `\\…` and `X:…` are absolute names, with either separator (`0x4247c9`-`0x4247dc`); a name
    /// with one leading separator is not.
    #[test]
    fn which_names_are_absolute() {
        for abs in [
            r"C:\x.txt",
            "C:/x.txt",
            r"\\host\x.txt",
            "//host/x.txt",
            r"\/host/x.txt",
            r"/\host\x.txt",
            "c:x.txt",
        ] {
            assert!(is_absolute(abs), "{abs:?}");
        }
        for rel in [r"\x.txt", "/x.txt", "/home/u/x.txt", r"WTF\x.txt", "x.txt"] {
            assert!(!is_absolute(rel), "{rel:?}");
        }
    }

    /// An absolute name finds the install folder with the whole name glued on, then with its last
    /// part (`0x421cc0`), with either separator; never the file it names elsewhere on the machine.
    #[test]
    fn an_absolute_name_is_found_in_the_install() {
        let i = Install::new("abs");
        let outside = Install::new("abs-outside");
        outside.put("Movie/Far.avi", b"outside");
        let far = outside.0.join("Movie").join("Far.avi");
        let far = far.to_str().unwrap();
        i.put("Far.avi", b"last part");
        i.put("host/Sub/Deep.avi", b"whole name");
        i.put("Deep.avi", b"last part of deep");
        let _g = lay(i.roots(false));
        // Whole name: a network name's parts below the install, in any case.
        assert_eq!(read(r"\\host\Sub\Deep.avi").unwrap(), b"whole name");
        assert_eq!(read("//HOST/sub/deep.AVI").unwrap(), b"whole name");
        assert_eq!(read(r"\/host\Sub/Deep.avi").unwrap(), b"whole name");
        // A drive is no folder of the install: only the last part answers.
        assert_eq!(
            read(r"D:\Games\Sub\Deep.avi").unwrap(),
            b"last part of deep"
        );
        assert_eq!(read("D:/Games/Far.avi").unwrap(), b"last part");
        // The machine's own path to a file outside never reads that file.
        assert_ne!(read(far).as_deref(), Some(&b"outside"[..]));
        #[cfg(unix)]
        {
            // A Unix path is no absolute name and misses the index: it reads nothing.
            assert_eq!(read(far), None);
            assert_eq!(read(&far.replace('/', "\\")), None);
            // As a network name it is still read inside the install only: its last part.
            assert_eq!(read(&format!("/{far}")).unwrap(), b"last part");
            // No separator after the drive: no last part, and `C:` is no folder.
            i.put("C:x.avi", b"file named C:x");
            assert_eq!(read("C:x.avi"), None);
        }
        #[cfg(windows)]
        assert_eq!(read(far).unwrap(), b"last part");
        assert_eq!(read(r"D:\Games\Gone.avi"), None);
    }

    /// Only `..` is the folder above. Windows evaluates `.` and `..` as written, before it trims
    /// trailing dots and spaces, and keeps three dots or more as a name (Microsoft's "File path
    /// formats on Windows systems", Path normalization), so `.. ` or `...` as a last part trims to
    /// this folder, before a separator `...` is a name, and a leading space (` ..`), a tab or a
    /// letter is never trimmed. One dot is this folder.
    #[test]
    fn which_parts_climb() {
        for (part, refused) in [
            ("..", true),
            (".. ", false),
            ("...", false),
            (". .", false),
            ("....", false),
            (".. .", false),
            ("...  ", false),
            ("..\t", false),
            (" ..", false),
            ("..x", false),
            ("x..", false),
            (".", false),
            (". ", false),
            ("", false),
            (" ", false),
        ] {
            assert_eq!(climbs(part), refused, "{part:?}");
        }
    }

    /// Each part as [`windows_parts`] reads it, before a separator and last: `None` when it folds
    /// away. Before a separator a part loses one trailing dot unless it is three dots or more; the
    /// last part loses all its trailing dots and spaces; nothing else is trimmed. `..` is refused
    /// before any fold ([`which_parts_climb`]), so it is not here.
    #[test]
    fn each_part_folds_as_windows_reads_it() {
        let table: &[(&str, Option<&str>, Option<&str>)] = &[
            ("x", Some("x"), Some("x")),
            ("x.", Some("x"), Some("x")),
            ("x..", Some("x."), Some("x")),
            ("x. ", Some("x. "), Some("x")),
            ("x .", Some("x "), Some("x")),
            ("x ", Some("x "), Some("x")),
            (" x", Some(" x"), Some(" x")),
            ("x.y", Some("x.y"), Some("x.y")),
            (".", None, None),
            (". ", Some(". "), None),
            (". .", Some(". "), None),
            (".. ", Some(".. "), None),
            (".. .", Some(".. "), None),
            (" ..", Some(" ."), None),
            ("...", Some("..."), None),
            ("....", Some("...."), None),
            ("...  ", Some("...  "), None),
            ("..\t", Some("..\t"), Some("..\t")),
            ("..x", Some("..x"), Some("..x")),
            (" ", Some(" "), None),
            ("", None, None),
        ];
        for &(part, mid, last) in table {
            let want: Vec<&str> = ["a"].into_iter().chain(mid).chain(["z"]).collect();
            assert_eq!(windows_parts(&format!(r"a\{part}\z")), want, "{part:?} mid");
            let want: Vec<&str> = ["a"].into_iter().chain(last).collect();
            assert_eq!(windows_parts(&format!(r"a\{part}")), want, "{part:?} last");
        }
    }

    /// Whole names and what Windows makes of them, as Microsoft documents it ("File path formats
    /// on Windows systems", Path normalization), with a trailing separator left off. The flag
    /// marks where Wine differs: its fold drops one trailing dot of every part before a separator,
    /// three dots or more too, so `...\` is `..\` there (which its NT layer then refuses) and
    /// `....\` is `...\`.
    const DOCUMENTED: &[(&str, &str, bool)] = &[
        (r"C:\a\b\..\x", r"C:\a\x", false),
        (r"C:\a\b\..", r"C:\a", false),
        (r"C:\a\b\.\x", r"C:\a\b\x", false),
        (r"C:\a\b\x.\y", r"C:\a\b\x\y", false),
        (r"C:\a\b\.. \x", r"C:\a\b\.. \x", false),
        (r"C:\a\b\..x\y", r"C:\a\b\..x\y", false),
        (r"C:\a\b\...\x", r"C:\a\b\...\x", true),
        (r"C:\a\b\....\x", r"C:\a\b\....\x", true),
        (r"C:\a\b\x ", r"C:\a\b\x", false),
        (r"C:\a\b\x. .", r"C:\a\b\x", false),
        (r"C:\a\b\...", r"C:\a\b", false),
    ];

    /// Benilla's fold gives Microsoft's documented result for each of [`DOCUMENTED`]'s names, on
    /// every host; a name holding `..` is refused instead.
    #[test]
    fn the_fold_matches_the_documented_names() {
        for &(name, folded, _) in DOCUMENTED {
            if name.split('\\').any(climbs) {
                continue;
            }
            assert_eq!(windows_parts(name).join("\\"), folded, "{name:?}");
        }
    }

    /// Whether this program runs under Wine: Wine's `ntdll.dll` exports `wine_get_version`.
    #[cfg(windows)]
    fn under_wine() -> bool {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: NUL-terminated ASCII names; `ntdll.dll` is loaded in every process and never
        // freed, so the handle stays valid.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
        }
    }

    /// Windows' own fold, `GetFullPathNameW` (which [`std::path::absolute`] calls), gives
    /// Microsoft's documented result for each of [`DOCUMENTED`]'s names. Under Wine the names
    /// where Wine is known to differ are left out: there this checks Wine, which is not Windows.
    #[cfg(windows)]
    #[test]
    fn windows_folds_the_documented_names() {
        let wine = under_wine();
        for &(name, folded, wine_differs) in DOCUMENTED {
            if wine && wine_differs {
                eprintln!("{name:?}: left out under Wine, a known Wine difference");
                continue;
            }
            let full = std::path::absolute(name).unwrap();
            let full = full.to_str().unwrap().trim_end_matches('\\');
            assert_eq!(full, folded, "{name:?} (under Wine: {wine})");
        }
    }

    /// A probe reads a name's parts as Windows does: the last part loses its trailing dots and
    /// spaces, any other part one trailing dot, so these find what 12340 on Windows finds. A
    /// trailing space before a separator stays, so `Sub \` is no `Sub\`.
    #[test]
    fn a_probe_reads_a_name_as_windows_does() {
        let i = Install::new("abs-trim");
        i.put("Sub/File.avi", b"whole name");
        let _g = lay(i.roots(false));
        let open = |name: &str| read_or_archives(name, archives);
        for name in [
            r"\\Sub\File.avi.",
            r"\\Sub\File.avi. . ",
            r"\\Sub\File.avi   ",
            r"\\Sub.\File.avi",
            "//Sub./File.avi..",
        ] {
            assert_eq!(open(name).unwrap(), b"whole name", "{name:?}");
        }
        assert_eq!(open(r"\\Sub \File.avi").unwrap(), b"archive");
        assert_eq!(windows_parts(r"a.\b..\.\c. ."), vec!["a", "b.", "c"]);
        assert_eq!(windows_parts(r"a \b \"), vec!["a ", "b "]);
        assert_eq!(
            windows_parts(r"...\....\.. \. .\..."),
            vec!["...", "....", ".. ", ". "]
        );
    }

    /// A name is folded once, as Windows folds it once for 12340: `Sub..\` is `Sub.`, which no
    /// folder `Sub` answers, on Windows too, where the probe's folder is in the form that stops a
    /// second fold ([`verbatim`]). Where a host allows a folder named `Sub.`, it answers.
    #[test]
    fn a_probe_folds_a_name_once() {
        let i = Install::new("abs-once");
        i.put("Sub/File.avi", b"folded twice");
        let _g = lay(i.roots(false));
        let open = |name: &str| read_or_archives(name, archives);
        assert_eq!(open(r"\\Sub..\File.avi").unwrap(), b"archive");
        assert_eq!(open(r"\\Sub.\File.avi").unwrap(), b"folded twice");
        #[cfg(unix)]
        {
            i.put("Dot./File.avi", b"folded once");
            assert_eq!(open(r"\\Dot..\File.avi").unwrap(), b"folded once");
        }
    }

    /// Where `canonicalize` fails, the install folder is put in the `\\?\` form by hand: drive,
    /// UNC share, device and already verbatim forms, either separator.
    #[test]
    fn a_folder_canonicalize_refuses_is_put_in_the_verbatim_form() {
        for (abs, want) in [
            (r"C:\Games\WoW", r"\\?\C:\Games\WoW"),
            ("C:/Games/WoW", r"\\?\C:\Games\WoW"),
            (r"\\server\share\WoW", r"\\?\UNC\server\share\WoW"),
            ("//server/share/WoW", r"\\?\UNC\server\share\WoW"),
            (r"\\.\R:\WoW", r"\\?\R:\WoW"),
            (r"\\?\R:\WoW", r"\\?\R:\WoW"),
            (r"\\?\UNC\server\share", r"\\?\UNC\server\share"),
        ] {
            assert_eq!(extended_length(abs), want, "{abs:?}");
        }
    }

    /// An absolute name with a `..` part finds nothing on disk, with either separator, not even
    /// the last part the install holds: a deviation, as 12340 lets Windows fold `..` to a file
    /// outside the install (`0x421cc0` -> `0x433650`). The refusal is the same on every host, so
    /// it holds on Windows too. Any other part of dots and spaces is a plain name, as Windows reads
    /// it (see [`which_parts_climb`]): it climbs on no host, and the install's last part answers.
    #[test]
    fn an_absolute_name_never_climbs_out() {
        let parent = Install::new("climb-abs");
        parent.put("Secret.txt", b"outside");
        parent.put("Game/Secret.txt", b"inside");
        parent.put("Game/Sub/Secret.txt", b"inside sub");
        let dir = parent.0.join("Game");
        let roots = install_roots(&dir, &dir.join("Data"), Some("enUS"), false);
        let _g = lay(roots);
        for bad in [
            r"C:\..\Secret.txt",
            "C:/../Secret.txt",
            r"\\..\Secret.txt",
            "//../Secret.txt",
            r"\\Sub\..\..\Secret.txt",
            r"D:\x\..",
            r"\\...\..\Secret.txt",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        for plain in [
            r"C:\.. \Secret.txt",
            r"C:\...\Secret.txt",
            "C:/... /Secret.txt",
            r"\\. .\Secret.txt",
            r"\\ ..\Secret.txt",
            r"\\Sub\....\Secret.txt",
        ] {
            assert_eq!(read(plain).unwrap(), b"inside", "{plain:?}");
        }
        // A last part that trims to nothing is the install folder, which is no file.
        assert_eq!(read(r"D:\x\.. "), None);
        assert_eq!(read(r"D:\x\..."), None);
        #[cfg(unix)]
        {
            // Where a host allows a folder named `...`, it is that folder, as on Windows.
            parent.put("Game/.../Secret.txt", b"three dots");
            assert_eq!(read(r"\\...\Secret.txt").unwrap(), b"three dots");
        }
        assert_eq!(read(r"\\Sub\.\Secret.txt").unwrap(), b"inside sub");
        // No host trims a tab, so `..\t` is a plain name: refused by none, its last part is
        // the install's.
        assert_eq!(read("C:\\..\t\\Secret.txt").unwrap(), b"inside");
    }

    /// Outside the drop-in build an absolute name misses the Blizzard folders the index leaves out.
    #[test]
    fn an_absolute_name_misses_the_folders_the_index_leaves_out() {
        let i = Install::new("abs-skip");
        i.put("Interface/FrameXML/FrameXML.toc", b"toc");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"\\Interface\FrameXML\FrameXML.toc"), None);
        drop(_g);
        let _g = lay(i.roots(true));
        assert_eq!(read(r"\\Interface\FrameXML\FrameXML.toc").unwrap(), b"toc");
    }

    /// The archives' answer in these tests.
    fn archives() -> Option<Vec<u8>> {
        Some(b"archive".to_vec())
    }

    /// After the install folder's two probes, an absolute name is looked for below `Data\`, then
    /// below `Data\<locale>\`, and then the archives answer (`0x421d4d`-`0x421ee3`, `0x421f10`).
    #[test]
    fn an_absolute_name_tries_data_then_the_locale_folder() {
        let i = Install::new("abs-probes");
        // 1 before 3: the whole name in the install folder.
        i.put("Sub/One.avi", b"install");
        i.put("Data/Sub/One.avi", b"data");
        // 2 before 3: the last part in the install folder.
        i.put("Two.avi", b"last part");
        i.put("Data/Sub/Two.avi", b"data");
        // 3 before 7.
        i.put("Data/Sub/Three.avi", b"data");
        i.put("Data/enUS/Sub/Three.avi", b"locale");
        // 7 alone.
        i.put("Data/enUS/Sub/Seven.avi", b"locale");
        let _g = lay(i.roots(false));
        let open = |name: &str| read_or_archives(name, archives);
        assert_eq!(open(r"\\Sub\One.avi").unwrap(), b"install");
        assert_eq!(open(r"\\Sub\Two.avi").unwrap(), b"last part");
        assert_eq!(open(r"\\Sub\Three.avi").unwrap(), b"data");
        assert_eq!(open(r"\\sub\three.AVI").unwrap(), b"data");
        assert_eq!(open("//Sub/Seven.avi").unwrap(), b"locale");
        assert_eq!(open(r"\\Sub\Gone.avi").unwrap(), b"archive");
        // A drive is no folder below `Data\` either: only the install's last part could answer.
        assert_eq!(open(r"D:\Sub\Three.avi").unwrap(), b"archive");
        // Without a locale there is no probe 7.
        drop(_g);
        let _g = lay(install_roots(&i.0, &i.0.join("Data"), None, false));
        assert_eq!(
            read_or_archives(r"\\Sub\Seven.avi", archives).unwrap(),
            b"archive"
        );
    }

    /// A folder where `Data\` (3), its `.bz` (4), its `.MPQ` (6) or the locale folder (7) should
    /// hold the file fails the open, archives and all; a folder in the install folder's two probes
    /// (1, 2) goes on to the next probe.
    #[test]
    fn a_folder_below_data_or_the_locale_fails_the_open() {
        let i = Install::new("abs-folders");
        let dir = |rel: &str| std::fs::create_dir_all(i.0.join(rel)).unwrap();
        dir("Data/Sub/Three.avi");
        dir("Data/Sub/Four.avi.bz");
        dir("Data/Sub/Six.avi.MPQ");
        dir("Data/enUS/Sub/Seven.avi");
        dir("Sub/One.avi");
        i.put("Data/Sub/One.avi", b"data");
        dir("Two.avi");
        i.put("Data/enUS/Sub/Two.avi", b"locale");
        dir("Sub/Archive.avi");
        let _g = lay(i.roots(false));
        let open = |name: &str| read_or_archives(name, archives);
        for failed in [
            r"\\Sub\Three.avi",
            r"\\Sub\Four.avi",
            r"\\Sub\Six.avi",
            r"\\Sub\Seven.avi",
            r"\\Sub",
            r"\\",
        ] {
            assert_eq!(open(failed), None, "{failed:?}");
        }
        assert_eq!(open(r"\\Sub\One.avi").unwrap(), b"data");
        assert_eq!(open(r"\\Sub\Two.avi").unwrap(), b"locale");
        assert_eq!(open(r"\\Sub\Archive.avi").unwrap(), b"archive");
    }

    /// A packed file that the `.bz` (4) or `.MPQ` (6) probe finds is passed over, as the index
    /// passes it over: the next probe or the archives answer.
    #[test]
    fn an_absolute_name_passes_a_packed_file_over() {
        let i = Install::new("abs-packed");
        i.put("Data/Sub/Bz.avi.bz", b"bz");
        i.put("Data/enUS/Sub/Bz.avi", b"locale");
        i.put("Data/Sub/Mpq.avi.MPQ", b"mpq");
        let _g = lay(i.roots(false));
        assert_eq!(
            read_or_archives(r"\\Sub\Bz.avi", archives).unwrap(),
            b"locale"
        );
        assert_eq!(
            read_or_archives(r"\\Sub\Mpq.avi", archives).unwrap(),
            b"archive"
        );
    }

    /// One leading separator makes no absolute name (`0x4247c9`-`0x4247d8` want `\\` or a `:`
    /// second), and no index key starts with one, so `\home\…` and `/home/…` are the archives'.
    #[test]
    fn one_leading_separator_is_the_archives() {
        let i = Install::new("one-sep");
        i.put("home/u/x.txt", b"install");
        i.put("Data/home/u/x.txt", b"data");
        i.put("x.txt", b"last part");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"home\u\x.txt").unwrap(), b"install");
        for name in [r"\home\u\x.txt", "/home/u/x.txt", r"/home\u/x.txt"] {
            assert_eq!(
                read_or_archives(name, archives).unwrap(),
                b"archive",
                "{name:?}"
            );
        }
    }

    /// An absolute name with a `..` part is the archives': the disk is not asked.
    #[test]
    fn an_absolute_name_that_climbs_is_the_archives() {
        let i = Install::new("climb-arch");
        std::fs::create_dir_all(i.0.join("Data/x")).unwrap();
        let _g = lay(i.roots(false));
        assert_eq!(read_or_archives(r"\\..\x", archives).unwrap(), b"archive");
    }

    /// A bare name finds only a file directly in one of the folders: the agreements, by name.
    #[test]
    fn a_bare_name_is_a_file_directly_in_a_folder() {
        let i = Install::new("bare");
        i.put("Data/Credits.html", b"data");
        i.put("Data/eula.html", b"data");
        i.put("EULA.html", b"root");
        i.put("Interface/tos.html", b"deep");
        let _g = lay(i.roots(false));
        assert_eq!(read("credits.html").unwrap(), b"data");
        assert_eq!(read("eula.html").unwrap(), b"root");
        assert_eq!(read("tos.html"), None);
    }

    /// The install folder's own walk leaves out `Data\`, which is walked as a folder of its own,
    /// and every `.svn` folder (`0x4242e3`, `0x42430f`); `Data\<locale>\` is in both `Data\`'s walk
    /// and its own, under its own key in each. A `Data` folder inside `Data\` is left out too.
    #[test]
    fn the_install_walk_leaves_out_data_and_svn() {
        let i = Install::new("skip");
        i.put("Data/a.txt", b"data");
        i.put("Data/enUS/b.txt", b"locale");
        i.put(".svn/c.txt", b"svn");
        i.put("Interface/.SVN/d.txt", b"svn");
        let _g = lay(i.roots(false));
        assert_eq!(read(r"Data\a.txt"), None);
        assert_eq!(read("a.txt").unwrap(), b"data");
        assert_eq!(read(r"enUS\b.txt").unwrap(), b"locale");
        assert_eq!(read("b.txt").unwrap(), b"locale");
        assert_eq!(read(r".svn\c.txt"), None);
        assert_eq!(read(r"Interface\.svn\d.txt"), None);
        i.put("Data/Data/e.txt", b"inner");
        i.put("Interface/Data/f.txt", b"deep");
        drop_index();
        assert_eq!(
            read(r"Data\e.txt"),
            None,
            "each walk leaves out its own Data"
        );
        assert_eq!(read(r"Interface\Data\f.txt").unwrap(), b"deep");
    }

    /// The `Data` skip is a byte compare (`0x428730`): an install whose data folder is spelled
    /// `data` has it walked as an install subfolder too, as `data\…`.
    #[test]
    fn the_data_skip_heeds_case() {
        let dir = std::env::temp_dir().join(format!(
            "benilla-loose-datacase-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data").join("a.txt"), b"data").unwrap();
        let _g = lay(install_roots(&dir, &dir.join("data"), None, false));
        assert_eq!(read("a.txt").unwrap(), b"data");
        assert_eq!(read(r"data\a.txt").unwrap(), b"data");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path that climbs out, or has an empty or `.` part, never matches in the index.
    #[test]
    fn a_path_that_climbs_out_never_matches() {
        let i = Install::new("climb");
        i.put("WTF/x.txt", b"x");
        let _g = lay(i.roots(false));
        assert!(read(r"WTF\x.txt").is_some());
        for bad in [
            r"Interface\..\WTF\x.txt",
            r"..\WTF\x.txt",
            r".\WTF\x.txt",
            r"WTF\\x.txt",
            r"\WTF\x.txt",
            "",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    /// A loose `.bz` or `.MPQ` is no file of its own name here (12340 reads it packed).
    #[test]
    fn packed_loose_files_are_left_out() {
        let i = Install::new("packed");
        i.put("Interface/a.blp.bz", b"bz");
        i.put("Interface/b.blp.MPQ", b"mpq");
        i.put("Data/common.MPQ", b"archive");
        i.put("Interface/.bz", b"bare");
        let _g = lay(i.roots(false));
        assert_eq!(current().count(), 0);
        assert_eq!(read(r"Interface\a.blp"), None);
        assert_eq!(read(r"Interface\a.blp.bz"), None);
        assert_eq!(read("common.MPQ"), None);
    }

    /// Outside the drop-in build the index leaves out what the drop-in's login screen moves away,
    /// and nothing else; the drop-in's index takes the folders as they are (after its own move).
    #[test]
    fn only_the_drop_in_indexes_the_folders_its_login_screen_moves() {
        let i = Install::new("blizzard");
        i.put("Interface/GlueXML/GlueXML.toc", b"glue");
        i.put("Interface/FrameXML/FrameXML.toc", b"frame");
        i.put(
            "Interface/AddOns/Blizzard_AuctionUI/Blizzard_AuctionUI.toc",
            b"auction",
        );
        i.put("Interface/AddOns/Blizzard_NoToc/x.lua", b"kept");
        i.put("Interface/AddOns/Mine/Mine.toc", b"mine");
        i.put("Interface/Custom.lua", b"custom");
        i.put("Data/Interface/GlueXML/GlueXML.toc", b"data glue");
        {
            let _g = lay(i.roots(false));
            assert_eq!(
                read(r"Interface\GlueXML\GlueXML.toc").unwrap(),
                b"data glue",
                "the move leaves `Data\\Interface` alone"
            );
            assert_eq!(read(r"Interface\FrameXML\FrameXML.toc"), None);
            assert_eq!(
                read(r"Interface\AddOns\Blizzard_AuctionUI\Blizzard_AuctionUI.toc"),
                None
            );
            assert_eq!(
                read(r"Interface\AddOns\Blizzard_NoToc\x.lua").unwrap(),
                b"kept"
            );
            assert_eq!(read(r"Interface\AddOns\Mine\Mine.toc").unwrap(), b"mine");
            assert_eq!(read(r"Interface\Custom.lua").unwrap(), b"custom");
        }
        let _g = lay(i.roots(true));
        assert_eq!(read(r"Interface\GlueXML\GlueXML.toc").unwrap(), b"glue");
        assert_eq!(read(r"Interface\FrameXML\FrameXML.toc").unwrap(), b"frame");
    }

    /// The folders the index leaves out are the ones the move takes: one predicate for both.
    #[test]
    fn the_blizzard_folders_are_the_moves() {
        let i = Install::new("moves");
        i.put("Interface/GlueXML/x.lua", b"");
        i.put("Interface/AddOns/blizzard_lower/blizzard_lower.toc", b"");
        i.put("Interface/AddOns/Blizzard_NoToc/x.lua", b"");
        i.put("Interface/AddOns/NotBlizzard/NotBlizzard.toc", b"");
        let mut got = blizzard_interface_folders(&i.0.join("Interface"));
        got.sort();
        assert_eq!(
            got,
            vec![
                i.0.join("Interface/AddOns/blizzard_lower"),
                i.0.join("Interface/GlueXML"),
            ]
        );
    }

    /// A file added after the index was built stays unseen until the index is dropped, and an
    /// index built again sees it (the test in 12340: `nil` from `SetTexture`, no open, until
    /// `/reload`).
    #[test]
    fn a_file_added_later_waits_for_the_next_build() {
        let i = Install::new("later");
        i.put("Interface/Icons/Old.blp", b"old");
        let _g = lay(i.roots(false));
        assert!(read(r"Interface\Icons\Old.blp").is_some());
        i.put("Interface/Icons/New.blp", b"new");
        assert_eq!(read(r"Interface\Icons\New.blp"), None);
        drop_index();
        assert!(!is_built());
        assert_eq!(read(r"Interface\Icons\New.blp").unwrap(), b"new");
        // A file rewritten in place is read as it is now: the index holds paths.
        i.put("Interface/Icons/Old.blp", b"rewritten");
        assert_eq!(read(r"Interface\Icons\Old.blp").unwrap(), b"rewritten");
    }

    /// A test that lays no folder has no loose files, whatever install the machine has.
    #[test]
    fn a_test_that_names_no_folder_reads_nothing_loose() {
        assert_eq!(current().count(), 0);
        assert_eq!(read(r"WTF\DefaultBindings.wtf"), None);
    }

    /// A folder linked into itself is walked once.
    #[cfg(unix)]
    #[test]
    fn a_folder_linked_into_itself_is_walked_once() {
        let i = Install::new("cycle");
        i.put("Interface/a.txt", b"a");
        std::os::unix::fs::symlink(i.0.join("Interface"), i.0.join("Interface/loop")).unwrap();
        let _g = lay(i.roots(false));
        assert_eq!(read(r"Interface\a.txt").unwrap(), b"a");
        assert_eq!(read(r"Interface\loop\a.txt"), None);
    }

    /// Two folders linked into each other end the walk, and a link to a folder beside it is
    /// followed, whichever of the two the walk meets first.
    #[cfg(unix)]
    #[test]
    fn links_between_folders_are_followed_until_they_turn_back() {
        use std::os::unix::fs::symlink;
        let i = Install::new("links");
        i.put("Interface/One/a.txt", b"a");
        i.put("Interface/Two/b.txt", b"b");
        symlink(i.0.join("Interface/Two"), i.0.join("Interface/One/two")).unwrap();
        symlink(i.0.join("Interface/One"), i.0.join("Interface/Two/one")).unwrap();
        let _g = lay(i.roots(false));
        assert_eq!(read(r"Interface\One\two\b.txt").unwrap(), b"b");
        assert_eq!(read(r"Interface\Two\b.txt").unwrap(), b"b");
        assert_eq!(read(r"Interface\Two\one\a.txt").unwrap(), b"a");
        assert_eq!(read(r"Interface\One\two\one\a.txt"), None);
    }
}
