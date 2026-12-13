//! A collection as a folder of JSON files, so a team can keep it in git:
//! `collection.json` (its name, variables, auth and scripts), a real folder
//! with a `folder.json` for each of its folders, and one `<name>.json` per
//! request. Paths are relative, with `/`.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use crate::model::{Auth, Collection, Folder, Request};

pub const COLLECTION: &str = "collection.json";
const FOLDER: &str = "folder.json";

/// `name` as a file or folder name any system takes.
pub fn file_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c }).take(100).collect();
    let s = s.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if s.is_empty() { "Untitled".into() } else { s.into() }
}

/// `name`, else `name 2`, `name 3`…: the first `taken` does not hold.
pub fn free(name: &str, taken: impl Fn(&str) -> bool) -> String {
    (1..).map(|n| if n == 1 { name.to_owned() } else { format!("{name} {n}") }).find(|n| !taken(n)).unwrap_or_default()
}

/// A short name that stays the same for the folder at `dir`: keychain keys cannot hold a long path.
pub fn tag(dir: &str) -> String {
    let h = dir.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{h:016x}")
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default() + "\n"
}

/// Every file of `c`, by path.
pub fn split(c: &Collection) -> Vec<(String, String)> {
    let mut top = serde_json::to_value(c).unwrap_or_default();
    if let Some(o) = top.as_object_mut() {
        o.remove("requests");
        o.remove("folders");
    }
    let mut out = vec![(COLLECTION.to_owned(), pretty(&top))];
    // Every folder, with the ones holding it: those with scripts first, in their order.
    let mut paths: Vec<Vec<String>> = Vec::new();
    for p in c.folders.iter().map(|f| &f.path).chain(c.requests.iter().map(|r| &r.folder)) {
        for i in 1..=p.len() {
            if !paths.iter().any(|q| q[..] == p[..i]) {
                paths.push(p[..i].to_vec());
            }
        }
    }
    paths.sort_by_key(|p| p.len());
    // Names in use in each folder, lowercase: some systems take Get and GET as one.
    let mut taken: HashMap<String, HashSet<String>> = HashMap::from([(String::new(), HashSet::from([COLLECTION.to_owned()]))]);
    let mut take = |dir: &str, name: &str, ext: &str| {
        let used = taken.entry(dir.to_owned()).or_insert_with(|| HashSet::from([FOLDER.to_owned()]));
        let n = free(&file_name(name), |n| used.contains(&format!("{n}{ext}").to_lowercase()));
        used.insert(format!("{n}{ext}").to_lowercase());
        if dir.is_empty() { format!("{n}{ext}") } else { format!("{dir}/{n}{ext}") }
    };
    let mut dirs: HashMap<Vec<String>, String> = HashMap::from([(Vec::new(), String::new())]);
    let seq = |p: &[String]| c.folders.iter().position(|f| f.path == p).unwrap_or(c.folders.len() + 1);
    let mut ordered = paths.clone();
    ordered.sort_by_key(|p| seq(p));
    for p in &paths {
        let dir = take(&dirs[&p[..p.len() - 1]], &p[p.len() - 1], "");
        let f = c.folders.iter().find(|f| f.path == *p);
        let mut v = serde_json::json!({ "name": p[p.len() - 1], "seq": ordered.iter().position(|q| q == p) });
        for (k, s) in [("pre_script", f.map(|f| &f.pre_script)), ("post_script", f.map(|f| &f.post_script))] {
            if let Some(s) = s.filter(|s| !s.is_empty()) {
                v[k] = Value::from(s.as_str());
            }
        }
        out.push((format!("{dir}/{FOLDER}"), pretty(&v)));
        dirs.insert(p.clone(), dir);
    }
    for (i, r) in c.requests.iter().enumerate() {
        let mut v = serde_json::to_value(r).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove("folder");
            o.insert("seq".into(), i.into());
        }
        out.push((take(&dirs[&r.folder], &r.name, ".json"), pretty(&v)));
    }
    out
}

/// The collection the files of its folder make, and the files that could not be read.
pub fn join(files: &[(String, String)]) -> Result<(Collection, Vec<String>), String> {
    let text = files.iter().find(|(p, _)| p == COLLECTION).map(|(_, t)| t).ok_or("The folder has no collection.json.")?;
    let mut c: Collection = serde_json::from_str(text).map_err(|e| format!("collection.json: {e}"))?;
    // A collection has no collection above it to inherit from.
    if c.auth == Auth::Inherit {
        c.auth = Auth::None;
    }
    let dir_of = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
    let name_of = |p: &str| p.rsplit_once('/').map_or(p, |(_, n)| n).to_owned();
    let mut folders: BTreeMap<String, (String, usize, String, String)> = BTreeMap::new();
    let mut skipped = Vec::new();
    for (p, t) in files.iter().filter(|(p, _)| name_of(p) == FOLDER) {
        match serde_json::from_str::<Value>(t) {
            Ok(v) => {
                let s = |k: &str| v[k].as_str().unwrap_or_default().to_owned();
                let name = Some(s("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| name_of(&dir_of(p)));
                folders.insert(dir_of(p), (name, v["seq"].as_u64().map_or(usize::MAX, |s| s as usize), s("pre_script"), s("post_script")));
            }
            Err(_) => skipped.push(p.clone()),
        }
    }
    // A folder's names, outermost first: from its folder.json, else the folder's own name.
    let path = |dir: &str| -> Vec<String> {
        let mut at = String::new();
        dir.split('/').filter(|s| !s.is_empty()).map(|seg| {
            at = if at.is_empty() { seg.to_owned() } else { format!("{at}/{seg}") };
            folders.get(&at).map_or_else(|| seg.to_owned(), |f| f.0.clone())
        }).collect()
    };
    let mut requests: Vec<(usize, &str, Request)> = Vec::new();
    for (p, t) in files.iter().filter(|(p, _)| p != COLLECTION && name_of(p) != FOLDER && p.ends_with(".json")) {
        let Ok(mut v) = serde_json::from_str::<Value>(t) else {
            skipped.push(p.clone());
            continue;
        };
        let seq = v.get("seq").and_then(Value::as_u64).map_or(usize::MAX, |s| s as usize);
        if let Some(o) = v.as_object_mut() {
            o.remove("seq");
        }
        match serde_json::from_value::<Request>(v) {
            Ok(mut r) => {
                r.folder = path(&dir_of(p));
                requests.push((seq, p, r));
            }
            Err(_) => skipped.push(p.clone()),
        }
    }
    requests.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    c.requests = requests.into_iter().map(|(_, _, r)| r).collect();
    let mut kept: Vec<_> = folders.iter().collect();
    kept.sort_by_key(|(d, f)| (f.1, *d));
    // A folder is kept for its scripts, or when nothing else would show it.
    c.folders = kept
        .into_iter()
        .map(|(d, f)| Folder { path: path(d), pre_script: f.2.clone(), post_script: f.3.clone() })
        .filter(|f| !f.pre_script.is_empty() || !f.post_script.is_empty() || !c.requests.iter().any(|r| r.folder.starts_with(&f.path)))
        .collect();
    Ok((c, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str, folder: &[&str]) -> Request {
        let mut r: Request = serde_json::from_value(serde_json::json!({ "name": name, "method": "GET", "url": "https://x" })).unwrap();
        r.folder = folder.iter().map(|s| s.to_string()).collect();
        r
    }

    #[test]
    fn a_collection_comes_back_whole_from_its_files() {
        let folder = |p: &[&str], pre: &str| Folder { path: p.iter().map(|s| s.to_string()).collect(), pre_script: pre.into(), post_script: String::new() };
        let c = Collection {
            name: "Shop".into(),
            pre_script: "pm.x()".into(),
            requests: vec![request("List", &[]), request("Get", &["Users", "Admin"]), request("get", &["Users", "Admin"]), request("a/b: c?", &[]), request("collection", &[])],
            folders: vec![folder(&["Users"], "pm.y()"), folder(&["Empty"], "")],
            auth: Auth::None,
            ..Collection::default()
        };
        let files = split(&c);
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["collection.json", "Users/folder.json", "Empty/folder.json", "Users/Admin/folder.json", "List.json", "Users/Admin/Get.json", "Users/Admin/get 2.json", "a-b- c-.json", "collection 2.json"]);
        assert!(!files[0].1.contains("requests") && files[5].1.contains("\"seq\": 1") && !files[5].1.contains("folder"));
        assert_eq!(join(&files), Ok((c, vec![])));
    }

    #[test]
    fn files_made_by_hand_are_read_and_bad_ones_counted() {
        let files = vec![
            ("collection.json".to_owned(), r#"{"name":"Mine"}"#.to_owned()),
            ("Auth/Login.json".to_owned(), r#"{"name":"Login","method":"POST","url":"https://x"}"#.to_owned()),
            ("Broken.json".to_owned(), "{".to_owned()),
            ("notes.md".to_owned(), "hi".to_owned()),
        ];
        let (c, skipped) = join(&files).unwrap();
        assert_eq!((c.name.as_str(), skipped), ("Mine", vec!["Broken.json".to_owned()]));
        assert_eq!(c.auth, Auth::None);
        assert_eq!(c.requests[0].folder, ["Auth"]);
        assert!(join(&files[1..]).is_err(), "no collection.json");
        assert_eq!(file_name(" ..a/b.. "), "a-b");
        assert_eq!(file_name("..."), "Untitled");
    }
}
