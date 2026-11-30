//! What the HTTP Client does to collections on disk: find them in a
//! project, add folders and requests, rename, and reorder siblings (the
//! `seq` field). Errors are messages for the user.

use std::fs;
use std::path::{Path, PathBuf};

use crate::collection::{file_name_for, Collection, Entry, File, Format};
use crate::model::{CollectionRoot, Folder, Request};
use crate::{yaml, yaml_map};

/// Folders never searched for collections (dependencies, build output).
const SKIPPED: [&str; 3] = ["vendor", "node_modules", "target"];
/// How deep under the project root collections are looked for.
const MAX_DEPTH: usize = 6;
/// Folders looked at, at most: a huge tree stops early.
const MAX_FOLDERS: usize = 20_000;

/// The collections under `root` (itself included), sorted by path.
/// Hidden folders, dependencies and links are skipped, and a collection's
/// own folders are not searched (collections do not nest).
pub fn find_collections(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut visited = 0;
    while let Some((dir, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_FOLDERS {
            break;
        }
        if Format::detect(&dir).is_some() {
            found.push(dir);
            continue;
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for item in read.flatten() {
            let name = item.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || SKIPPED.contains(&name.as_ref()) {
                continue;
            }
            // `file_type` does not follow links: no cycles.
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push((item.path(), depth + 1));
            }
        }
    }
    found.sort();
    found
}

fn msg(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn checked(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        Err("Enter a name".into())
    } else {
        Ok(name)
    }
}

fn same_kind(entry: &Entry, folder: bool) -> bool {
    !matches!(entry, Entry::Broken { .. }) && entry.is_folder() == folder
}

/// The `seq` after the last folder (or request) of `dir`.
fn next_seq(c: &Collection, dir: &Path, folder: bool) -> i64 {
    c.children_of(dir)
        .unwrap_or_default()
        .iter()
        .filter(|e| same_kind(e, folder))
        .filter_map(Entry::seq)
        .max()
        .unwrap_or(0)
        + 1
}

/// Whether `target` is taken by another file (a case-only rename of the
/// same file is not).
fn taken(path: &Path, target: &Path) -> bool {
    target != path
        && target.exists()
        && !target
            .to_string_lossy()
            .eq_ignore_ascii_case(&path.to_string_lossy())
}

/// Adds the folder `name` to `parent` (a folder of `c` or its root), after
/// its other folders. Returns the new folder.
pub fn create_folder(c: &Collection, parent: &Path, name: &str) -> Result<PathBuf, String> {
    let name = checked(name)?;
    let dir = parent.join(file_name_for(name));
    if dir.exists() {
        return Err(format!("\"{}\" already exists", file_name_for(name)));
    }
    let seq = next_seq(c, parent, true);
    fs::create_dir_all(&dir).map_err(msg)?;
    File::new(
        c.format,
        Folder {
            name: name.into(),
            seq: Some(seq),
            ..Folder::default()
        },
    )
    .save(&dir.join(c.format.folder_file()))
    .map_err(msg)?;
    Ok(dir)
}

/// Adds `request` to `parent` (a folder of `c` or its root), after its
/// other requests, in a file named after it. Returns the new file.
pub fn create_request(
    c: &Collection,
    parent: &Path,
    mut request: Request,
) -> Result<PathBuf, String> {
    let name = checked(&request.name)?.to_string();
    let file_name = format!("{}.{}", file_name_for(&name), c.format.ext());
    let path = parent.join(&file_name);
    if path.exists() {
        return Err(format!("\"{file_name}\" already exists"));
    }
    request.name = name;
    request.seq = Some(next_seq(c, parent, false));
    File::new(c.format, request).save(&path).map_err(msg)?;
    Ok(path)
}

/// A copy of the request at `path` in the same folder, named `… copy`
/// (`… copy 2` when taken), with everything in it — examples too. Bruno's
/// Clone. Returns the new file.
pub fn duplicate_request(c: &Collection, path: &Path) -> Result<PathBuf, String> {
    let mut request = File::<Request>::open(c.format, path)
        .map_err(|e| format!("Could not read {}: {e}", path.display()))?
        .value;
    let parent = path.parent().ok_or("The request has no folder")?;
    let base = format!("{} copy", request.name.trim());
    let mut name = base.clone();
    let mut n = 2;
    while parent
        .join(format!("{}.{}", file_name_for(&name), c.format.ext()))
        .exists()
    {
        name = format!("{base} {n}");
        n += 1;
    }
    request.name = name;
    // Saved again as Bruno writes them.
    for example in &mut request.examples {
        example.source = None;
    }
    create_request(c, parent, request)
}

/// Renames the request at `path`: its name and its file. Returns the file.
pub fn rename_request(c: &Collection, path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = checked(name)?;
    let mut file = File::<Request>::open(c.format, path).map_err(msg)?;
    let target = path.with_file_name(format!("{}.{}", file_name_for(name), c.format.ext()));
    if taken(path, &target) {
        return Err(format!("\"{}\" already exists", target.display()));
    }
    if target != path {
        fs::rename(path, &target).map_err(msg)?;
    }
    file.value.name = name.into();
    file.save(&target).map_err(msg)?;
    Ok(target)
}

/// Renames the folder `dir`: its name and the folder itself. Returns the
/// folder.
pub fn rename_folder(c: &Collection, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = checked(name)?;
    let target = dir.with_file_name(file_name_for(name));
    if taken(dir, &target) {
        return Err(format!("\"{}\" already exists", target.display()));
    }
    if target != dir {
        fs::rename(dir, &target).map_err(msg)?;
    }
    let folder_file = target.join(c.format.folder_file());
    let mut file = if folder_file.is_file() {
        File::<Folder>::open(c.format, &folder_file).map_err(msg)?
    } else {
        File::new(c.format, Folder::default())
    };
    file.value.name = name.into();
    file.save(&folder_file).map_err(msg)?;
    Ok(target)
}

/// Renames the collection (`opencollection.yml` / `bruno.json`); its
/// folder keeps its name, as in Bruno.
pub fn rename_collection(c: &Collection, name: &str) -> Result<(), String> {
    let name = checked(name)?;
    let (path, text) = match c.format {
        Format::Yaml => {
            let path = c.root.join("opencollection.yml");
            let mut doc = yaml::parse(&fs::read_to_string(&path).map_err(msg)?).map_err(msg)?;
            let old = yaml_map::read_collection(&doc);
            let new = CollectionRoot {
                name: name.into(),
                ..old.clone()
            };
            yaml_map::write_collection(&mut doc, &old, &new);
            (path, yaml::emit(&doc))
        }
        Format::Bru => {
            let path = c.root.join("bruno.json");
            let text = fs::read_to_string(&path).map_err(msg)?;
            let text = json_set_name(&text, name).ok_or("bruno.json has no name to change")?;
            (path, text)
        }
    };
    phpide_core::fsutil::write_atomic(&path, text.as_bytes()).map_err(msg)
}

/// Replaces the collection's own headers, auth and variables (what its
/// requests inherit).
pub fn set_collection_defaults(
    c: &Collection,
    defaults: &crate::model::Defaults,
) -> Result<(), String> {
    let (path, text) = match c.format {
        Format::Yaml => {
            let path = c.root.join("opencollection.yml");
            let mut doc = yaml::parse(&fs::read_to_string(&path).map_err(msg)?).map_err(msg)?;
            let old = yaml_map::read_collection(&doc);
            let new = CollectionRoot {
                defaults: defaults.clone(),
                ..old.clone()
            };
            yaml_map::write_collection(&mut doc, &old, &new);
            (path, yaml::emit(&doc))
        }
        Format::Bru => {
            let path = c.root.join("collection.bru");
            let text = fs::read_to_string(&path).unwrap_or_default();
            let mut doc = crate::bru::BruDoc::parse(&text).map_err(msg)?;
            let old = crate::bru_map::read_defaults(&doc);
            crate::bru_map::write_defaults(&mut doc, &old, defaults);
            (path, doc.render())
        }
    };
    phpide_core::fsutil::write_atomic(&path, text.as_bytes()).map_err(msg)
}

/// Replaces a folder's own headers, auth and variables.
pub fn set_folder_defaults(
    c: &Collection,
    dir: &Path,
    defaults: &crate::model::Defaults,
) -> Result<(), String> {
    let file = dir.join(c.format.folder_file());
    let mut folder = if file.is_file() {
        File::<Folder>::open(c.format, &file).map_err(msg)?
    } else {
        File::new(
            c.format,
            Folder {
                name: dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                ..Folder::default()
            },
        )
    };
    folder.value.defaults = defaults.clone();
    folder.save(&file).map_err(msg).map(|_| ())
}

/// Adds an empty environment (`environments/<name>.<ext>`).
pub fn create_environment(c: &Collection, name: &str) -> Result<PathBuf, String> {
    let name = checked(name)?;
    let dir = c.root.join("environments");
    let path = dir.join(format!("{}.{}", file_name_for(name), c.format.ext()));
    if path.exists() || c.environments.iter().any(|(n, _)| n == name) {
        return Err(format!("The environment \"{name}\" already exists"));
    }
    fs::create_dir_all(&dir).map_err(msg)?;
    File::new(
        c.format,
        crate::model::Environment {
            name: name.to_string(),
            ..crate::model::Environment::default()
        },
    )
    .save(&path)
    .map_err(msg)?;
    Ok(path)
}

/// Writes an environment's variables (and color), keeping the rest of the
/// file.
pub fn save_environment(
    c: &Collection,
    path: &Path,
    environment: &crate::model::Environment,
) -> Result<(), String> {
    let mut file = File::<crate::model::Environment>::open(c.format, path).map_err(msg)?;
    let name = file.value.name.clone();
    file.value = environment.clone();
    file.value.name = name;
    // Secret values never go to the file (D18).
    for var in file.value.vars.iter_mut().filter(|v| v.secret) {
        var.value.clear();
    }
    file.save(path).map_err(msg).map(|_| ())
}

/// Renames an environment (its file, and its name in a YAML file).
pub fn rename_environment(c: &Collection, path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = checked(name)?;
    let target = path.with_file_name(format!("{}.{}", file_name_for(name), c.format.ext()));
    if taken(path, &target) {
        return Err(format!("The environment \"{name}\" already exists"));
    }
    let mut file = File::<crate::model::Environment>::open(c.format, path).map_err(msg)?;
    if target != path {
        fs::rename(path, &target).map_err(msg)?;
    }
    file.value.name = name.to_string();
    file.save(&target).map_err(msg)?;
    Ok(target)
}

/// Moves the folder or request at `path` one place up or down among its
/// siblings of the same kind, numbering their `seq` from 1 as Bruno does
/// (only files whose `seq` changes are written). Returns whether it moved.
pub fn move_entry(c: &Collection, path: &Path, up: bool) -> Result<bool, String> {
    let entry = c
        .entry(path)
        .ok_or_else(|| format!("{} is not in the collection", path.display()))?;
    let folder = entry.is_folder();
    let parent = path.parent().unwrap_or(c.root.as_path());
    let mut siblings: Vec<&Entry> = c
        .children_of(parent)
        .unwrap_or_default()
        .iter()
        .filter(|e| same_kind(e, folder))
        .collect();
    let Some(index) = siblings.iter().position(|e| e.path() == path) else {
        return Ok(false);
    };
    let target = if up {
        index.checked_sub(1)
    } else {
        (index + 1 < siblings.len()).then_some(index + 1)
    };
    let Some(target) = target else {
        return Ok(false);
    };
    siblings.swap(index, target);
    for (i, sibling) in siblings.iter().enumerate() {
        let seq = i as i64 + 1;
        if sibling.seq() != Some(seq) {
            set_seq(c.format, sibling, seq)?;
        }
    }
    Ok(true)
}

/// Moves the folder or request at `path` into `parent` (a folder of `c`
/// or its root), before its sibling `before` (of the same kind) or after
/// the last one — drag and drop. The siblings' `seq` is numbered from 1
/// again. Returns the new path.
pub fn move_into(
    c: &Collection,
    path: &Path,
    parent: &Path,
    before: Option<&Path>,
) -> Result<PathBuf, String> {
    let entry = c
        .entry(path)
        .ok_or_else(|| format!("{} is not in the collection", path.display()))?;
    let folder = entry.is_folder();
    let is_folder = parent == c.root || matches!(c.entry(parent), Some(Entry::Folder { .. }));
    if !is_folder {
        return Err("Drop it on a folder or on the collection".into());
    }
    if folder && parent.starts_with(path) {
        return Err("A folder cannot go into itself".into());
    }
    let target = if path.parent() == Some(parent) {
        path.to_path_buf()
    } else {
        let name = path.file_name().ok_or("No file name")?;
        let target = parent.join(name);
        if taken(path, &target) {
            return Err(format!(
                "\"{}\" already exists there",
                name.to_string_lossy()
            ));
        }
        fs::rename(path, &target).map_err(msg)?;
        target
    };
    let c = Collection::load(&c.root).ok_or("The collection is gone")?;
    let mut order: Vec<PathBuf> = c
        .children_of(parent)
        .unwrap_or_default()
        .iter()
        .filter(|e| same_kind(e, folder) && e.path() != target)
        .map(|e| e.path().to_path_buf())
        .collect();
    let at = before
        .and_then(|b| order.iter().position(|p| p == b))
        .unwrap_or(order.len());
    order.insert(at, target.clone());
    for (i, p) in order.iter().enumerate() {
        let seq = i as i64 + 1;
        if let Some(sibling) = c.entry(p) {
            if sibling.seq() != Some(seq) {
                set_seq(c.format, sibling, seq)?;
            }
        }
    }
    Ok(target)
}

fn set_seq(format: Format, entry: &Entry, seq: i64) -> Result<(), String> {
    match entry {
        Entry::Request { path, .. } => {
            let mut file = File::<Request>::open(format, path).map_err(msg)?;
            file.value.seq = Some(seq);
            file.save(path).map_err(msg)?;
        }
        Entry::Folder { path, name, .. } => {
            let folder_file = path.join(format.folder_file());
            let mut file = if folder_file.is_file() {
                File::<Folder>::open(format, &folder_file).map_err(msg)?
            } else {
                File::new(
                    format,
                    Folder {
                        name: name.clone(),
                        ..Folder::default()
                    },
                )
            };
            file.value.seq = Some(seq);
            file.save(&folder_file).map_err(msg)?;
        }
        Entry::Broken { .. } => {}
    }
    Ok(())
}

/// `text` (a JSON object) with its top-level `"name"` string replaced and
/// everything else as it was.
fn json_set_name(text: &str, name: &str) -> Option<String> {
    let bytes = text.as_bytes();
    // The index after the string that starts at `start`.
    let string_end = |start: usize| {
        let mut i = start + 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'"' => return Some(i + 1),
                _ => i += 1,
            }
        }
        None
    };
    let skip_space = |mut i: usize| {
        while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let mut depth = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                let end = string_end(i)?;
                let colon = skip_space(end);
                // A key of the top-level object.
                if depth == 1 && bytes.get(colon) == Some(&b':') {
                    let key: String = serde_json::from_str(&text[i..end]).ok()?;
                    let value = skip_space(colon + 1);
                    if key == "name" && bytes.get(value) == Some(&b'"') {
                        let value_end = string_end(value)?;
                        let quoted = serde_json::to_string(name).ok()?;
                        return Some(format!("{}{quoted}{}", &text[..value], &text[value_end..]));
                    }
                    i = value;
                } else {
                    i = end;
                }
            }
            _ => i += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::create_collection;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("phpide-http-ops-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(Entry::name).collect()
    }

    #[test]
    fn collections_are_found_outside_dependencies_and_hidden_folders() {
        let root = temp("find");
        create_collection(&root.join("http/shop"), "Shop", Format::Yaml).unwrap();
        create_collection(&root.join("docs/api"), "Docs", Format::Bru).unwrap();
        // Not searched: dependencies, hidden folders, inside a collection.
        create_collection(&root.join("vendor/acme/api"), "Vendor", Format::Yaml).unwrap();
        create_collection(&root.join(".cache/api"), "Hidden", Format::Yaml).unwrap();
        create_collection(&root.join("http/shop/nested"), "Nested", Format::Yaml).unwrap();
        assert_eq!(
            find_collections(&root),
            [root.join("docs/api"), root.join("http/shop")]
        );
        // The project itself can be the collection.
        let own = temp("find-own");
        create_collection(&own, "Own", Format::Bru).unwrap();
        assert_eq!(find_collections(&own), std::slice::from_ref(&own));
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&own).unwrap();
    }

    #[test]
    fn requests_are_duplicated_with_their_examples() {
        use crate::model::{Example, ExampleResponse, KeyValue};
        for format in [Format::Yaml, Format::Bru] {
            let root = temp(&format!("duplicate-{format:?}"));
            let c = create_collection(&root, "Shop", format).unwrap();
            let mut request = Request::new("Users", "get", "/users");
            request
                .headers
                .push(KeyValue::new("Accept", "application/json"));
            request.examples.push(Example {
                name: "200 OK".into(),
                response: ExampleResponse {
                    status: Some(200),
                    status_text: "OK".into(),
                    body_type: "json".into(),
                    body: "[]".into(),
                    ..ExampleResponse::default()
                },
                ..Example::default()
            });
            let original = create_request(&c, &root, request).unwrap();
            let c = Collection::load(&root).unwrap();
            let copy = duplicate_request(&c, &original).unwrap();
            let c = Collection::load(&root).unwrap();
            let again = duplicate_request(&c, &original).unwrap();
            let read = |p: &Path| File::<Request>::open(format, p).unwrap().value;
            let (a, b, d) = (read(&original), read(&copy), read(&again));
            assert_eq!(b.name, "Users copy");
            assert_eq!(d.name, "Users copy 2");
            assert_eq!(b.headers, a.headers);
            assert_eq!(b.examples.len(), 1);
            assert_eq!(b.examples[0].content(), a.examples[0].content());
            assert!(b.seq > a.seq);
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn folders_and_requests_are_added_after_their_siblings() {
        for format in [Format::Yaml, Format::Bru] {
            let root = temp(&format!("create-{}", format.ext()));
            let c = create_collection(&root, "Shop", format).unwrap();
            let users = create_folder(&c, &root, "Users").unwrap();
            let c = Collection::load(&root).unwrap();
            let orders = create_folder(&c, &root, "Orders").unwrap();
            assert_eq!(
                create_folder(&c, &root, "Users").unwrap_err(),
                "\"Users\" already exists"
            );
            let c = Collection::load(&root).unwrap();
            let list = create_request(
                &c,
                &users,
                Request::new("List users", "get", "{{base}}/users"),
            )
            .unwrap();
            assert_eq!(list, users.join(format!("List users.{}", format.ext())));
            let c = Collection::load(&root).unwrap();
            create_request(&c, &users, Request::new("Create: user", "post", "")).unwrap();
            let c = Collection::load(&root).unwrap();
            // Folders keep their order of creation, by `seq`.
            assert_eq!(names(&c.entries), ["Users", "Orders"]);
            let Entry::Folder { children, seq, .. } = c.entry(&users).unwrap() else {
                panic!()
            };
            assert_eq!(*seq, Some(1));
            assert_eq!(names(children), ["List users", "Create: user"]);
            let Entry::Request {
                method, seq, path, ..
            } = &children[1]
            else {
                panic!()
            };
            assert_eq!((method.as_str(), *seq), ("POST", Some(2)));
            assert_eq!(
                path.file_name().unwrap().to_string_lossy(),
                format!("Create- user.{}", format.ext())
            );
            assert_eq!(c.children_of(&orders).unwrap().len(), 0);
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn moving_renumbers_the_siblings_of_the_same_kind() {
        for format in [Format::Yaml, Format::Bru] {
            let root = temp(&format!("move-{}", format.ext()));
            let mut c = create_collection(&root, "Shop", format).unwrap();
            for name in ["A", "B", "C"] {
                create_request(&c, &root, Request::new(name, "get", "")).unwrap();
                c = Collection::load(&root).unwrap();
            }
            // A folder without a folder file (made outside Bruno).
            fs::create_dir(root.join("plain")).unwrap();
            create_folder(&c, &root, "Users").unwrap();
            c = Collection::load(&root).unwrap();
            assert_eq!(names(&c.entries), ["Users", "plain", "A", "B", "C"]);
            let c_path = root.join(format!("C.{}", format.ext()));
            assert!(move_entry(&c, &c_path, true).unwrap());
            c = Collection::load(&root).unwrap();
            assert_eq!(names(&c.entries), ["Users", "plain", "A", "C", "B"]);
            assert!(move_entry(&c, &c_path, true).unwrap());
            c = Collection::load(&root).unwrap();
            assert_eq!(names(&c.entries), ["Users", "plain", "C", "A", "B"]);
            // The first request does not go above the folders.
            assert!(!move_entry(&c, &c_path, true).unwrap());
            // Folders move among folders; the plain one gets a folder file.
            assert!(move_entry(&c, &root.join("plain"), true).unwrap());
            c = Collection::load(&root).unwrap();
            assert_eq!(names(&c.entries), ["plain", "Users", "C", "A", "B"]);
            assert!(root.join("plain").join(format.folder_file()).is_file());
            assert!(!move_entry(&c, &root.join("Users"), false).unwrap());
            let seqs: Vec<_> = c.entries.iter().map(Entry::seq).collect();
            assert_eq!(seqs, [Some(1), Some(2), Some(1), Some(2), Some(3)]);
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn renaming_changes_the_name_and_the_file() {
        for format in [Format::Yaml, Format::Bru] {
            let root = temp(&format!("rename-{}", format.ext()));
            let c = create_collection(&root, "Shop", format).unwrap();
            let users = create_folder(&c, &root, "Users").unwrap();
            let c = Collection::load(&root).unwrap();
            let list = create_request(&c, &users, Request::new("List", "get", "/users")).unwrap();
            let c = Collection::load(&root).unwrap();
            let people = rename_folder(&c, &users, "People").unwrap();
            assert_eq!(people, root.join("People"));
            let c = Collection::load(&root).unwrap();
            let list = people.join(list.file_name().unwrap());
            let renamed = rename_request(&c, &list, "All people").unwrap();
            assert!(!list.exists());
            assert_eq!(renamed, people.join(format!("All people.{}", format.ext())));
            rename_collection(&c, "Store").unwrap();
            let c = Collection::load(&root).unwrap();
            assert_eq!(c.name, "Store");
            let Entry::Folder {
                name,
                seq,
                children,
                ..
            } = &c.entries[0]
            else {
                panic!()
            };
            assert_eq!((name.as_str(), *seq), ("People", Some(1)));
            let Entry::Request { name, method, .. } = &children[0] else {
                panic!()
            };
            assert_eq!((name.as_str(), method.as_str()), ("All people", "GET"));
            let request = File::<Request>::open(format, &renamed).unwrap().value;
            assert_eq!(request.url, "/users");
            // Taken names are refused.
            let c = Collection::load(&root).unwrap();
            create_request(&c, &people, Request::new("Other", "get", "")).unwrap();
            let c = Collection::load(&root).unwrap();
            assert!(rename_request(&c, &renamed, "Other").is_err());
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn drag_and_drop_moves_into_folders_and_between_siblings() {
        for format in [Format::Yaml, Format::Bru] {
            let root = temp(&format!("dnd-{format:?}"));
            let c = create_collection(&root, "Shop", format).unwrap();
            let users = create_folder(&c, &root, "Users").unwrap();
            let c = Collection::load(&root).unwrap();
            let orders = create_folder(&c, &root, "Orders").unwrap();
            let c = Collection::load(&root).unwrap();
            let a = create_request(&c, &root, Request::new("A", "get", "")).unwrap();
            let c = Collection::load(&root).unwrap();
            let b = create_request(&c, &root, Request::new("B", "get", "")).unwrap();
            let c = Collection::load(&root).unwrap();
            let x = create_request(&c, &users, Request::new("X", "get", "")).unwrap();
            let c = Collection::load(&root).unwrap();

            // B before A at the root.
            assert_eq!(move_into(&c, &b, &root, Some(&a)).unwrap(), b);
            let c = Collection::load(&root).unwrap();
            assert_eq!(names(&c.entries), ["Users", "Orders", "B", "A"]);
            // A into Users, before X.
            let moved = move_into(&c, &a, &users, Some(&x)).unwrap();
            assert_eq!(moved, users.join(a.file_name().unwrap()));
            assert!(!a.exists());
            let c = Collection::load(&root).unwrap();
            assert_eq!(names(c.children_of(&users).unwrap()), ["A", "X"]);
            // Orders into Users; Users into itself is refused.
            let moved = move_into(&c, &orders, &users, None).unwrap();
            let c = Collection::load(&root).unwrap();
            assert_eq!(names(c.children_of(&users).unwrap()), ["Orders", "A", "X"]);
            assert!(move_into(&c, &users, &moved, None).is_err());
            // A name taken in the target folder.
            let c = Collection::load(&root).unwrap();
            let y = create_request(&c, &root, Request::new("X", "get", "")).unwrap();
            let c = Collection::load(&root).unwrap();
            assert!(move_into(&c, &y, &users, None)
                .unwrap_err()
                .contains("already exists"));
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn bruno_json_keeps_its_keys_when_renamed() {
        let text = "{\n  \"version\": \"1\",\n  \"name\": \"Old \\\"one\\\"\",\n  \"type\": \"collection\",\n  \"scripts\": { \"name\": \"inner\" },\n  \"ignore\": [\"name\", \".git\"]\n}\n";
        assert_eq!(
            json_set_name(text, "New/é").unwrap(),
            "{\n  \"version\": \"1\",\n  \"name\": \"New/é\",\n  \"type\": \"collection\",\n  \"scripts\": { \"name\": \"inner\" },\n  \"ignore\": [\"name\", \".git\"]\n}\n"
        );
        // Only the top-level key counts.
        assert_eq!(json_set_name("{\"a\": {\"name\": \"x\"}}", "y"), None);
        assert_eq!(
            json_set_name("{\"a\": [\"name\"], \"name\": \"x\"}", "y").unwrap(),
            "{\"a\": [\"name\"], \"name\": \"y\"}"
        );
    }
}
