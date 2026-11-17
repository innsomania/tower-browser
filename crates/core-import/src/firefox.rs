//! Firefox: `profiles.ini` and `places.sqlite`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::tempcopy::with_copy;
use crate::{
    ImportError, Imported, ImportedBookmark, ImportedVisit, app_support, db_error, web_url,
};

/// The profile folder Firefox uses by default, from `profiles.ini`: the
/// install default (`[Install…] Default=`), else the profile marked
/// `Default=1`, else the first profile.
pub(crate) fn profile_dir(home: &Path) -> Option<PathBuf> {
    let root = app_support(home).join("Firefox");
    let text = std::fs::read_to_string(root.join("profiles.ini")).ok()?;
    let rel = pick_profile(&text)?;
    Some(if rel.is_absolute() {
        rel
    } else {
        root.join(rel)
    })
}

#[derive(Default)]
struct Section {
    name: String,
    path: String,
    default: bool,
    install_default: String,
}

fn pick_profile(text: &str) -> Option<PathBuf> {
    let mut sections: Vec<Section> = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            sections.push(Section {
                name: name.to_owned(),
                ..Section::default()
            });
        } else if let (Some(cur), Some((k, v))) = (sections.last_mut(), line.split_once('=')) {
            match k.trim() {
                "Path" => v.trim().clone_into(&mut cur.path),
                "Default" if cur.name.starts_with("Profile") => cur.default = v.trim() == "1",
                "Default" => v.trim().clone_into(&mut cur.install_default),
                _ => {}
            }
        }
    }
    let profiles = || {
        sections
            .iter()
            .filter(|s| s.name.starts_with("Profile") && !s.path.is_empty())
    };
    let chosen = sections
        .iter()
        .filter(|s| s.name.starts_with("Install") && !s.install_default.is_empty())
        .map(|s| s.install_default.as_str())
        .next()
        .or_else(|| profiles().find(|s| s.default).map(|s| s.path.as_str()))
        .or_else(|| profiles().map(|s| s.path.as_str()).next())?;
    Some(PathBuf::from(chosen))
}

fn root_name(guid: &str, title: &str) -> String {
    match guid {
        "menu________" => "Bookmarks Menu".into(),
        "toolbar_____" => "Bookmarks Toolbar".into(),
        "unfiled_____" => "Other Bookmarks".into(),
        "mobile______" => "Mobile Bookmarks".into(),
        _ => title.to_owned(),
    }
}

struct Node {
    kind: i64,
    title: String,
    guid: String,
    url: Option<String>,
}

/// Reads the bookmark tree of `places.sqlite` (`moz_bookmarks`).
pub(crate) fn bookmarks(path: &Path) -> Result<Imported<ImportedBookmark>, ImportError> {
    let (nodes, children) = with_copy(path, |conn| {
        let mut stmt = conn
            .prepare(
                "SELECT b.id, b.type, b.parent, b.title, b.guid, p.url FROM moz_bookmarks b \
                 LEFT JOIN moz_places p ON p.id = b.fk ORDER BY b.parent, b.position, b.id",
            )
            .map_err(|e| db_error(&e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(2)?,
                    Node {
                        kind: r.get(1)?,
                        title: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        guid: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        url: r.get(5)?,
                    },
                ))
            })
            .map_err(|e| db_error(&e))?;
        let mut nodes = HashMap::new();
        let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
        for row in rows {
            let (id, parent, node) = row.map_err(|e| db_error(&e))?;
            children.entry(parent).or_default().push(id);
            nodes.insert(id, node);
        }
        Ok((nodes, children))
    })?;
    let mut out = Imported::default();
    let mut seen = HashSet::new();
    // Parent 0 holds the invisible root; its children are the real roots.
    let roots: Vec<i64> = children
        .get(&0)
        .into_iter()
        .flatten()
        .flat_map(|root| children.get(root).into_iter().flatten().copied())
        .collect();
    for id in roots {
        visit(
            id,
            &nodes,
            &children,
            &mut Vec::new(),
            &mut out,
            &mut seen,
            0,
        );
    }
    Ok(out)
}

fn visit(
    id: i64,
    nodes: &HashMap<i64, Node>,
    children: &HashMap<i64, Vec<i64>>,
    path: &mut Vec<String>,
    out: &mut Imported<ImportedBookmark>,
    seen: &mut HashSet<i64>,
    depth: usize,
) {
    if depth > 64 || !seen.insert(id) {
        return;
    }
    let Some(node) = nodes.get(&id) else { return };
    match node.kind {
        2 => {
            let name = if depth == 0 {
                root_name(&node.guid, &node.title)
            } else {
                node.title.clone()
            };
            path.push(name);
            for child in children.get(&id).into_iter().flatten() {
                visit(*child, nodes, children, path, out, seen, depth + 1);
            }
            path.pop();
        }
        1 => match node.url.as_deref().and_then(web_url) {
            Some(url) => out.items.push(ImportedBookmark {
                title: node.title.clone(),
                url,
                folder_path: path.clone(),
            }),
            None => out.skipped += 1,
        },
        _ => {}
    }
}

/// Reads the newest `cap` visits of `places.sqlite`.
pub(crate) fn history(path: &Path, cap: usize) -> Result<Imported<ImportedVisit>, ImportError> {
    with_copy(path, |conn| {
        let mut stmt = conn
            .prepare(
                "SELECT p.url, p.title, v.visit_date FROM moz_historyvisits v \
                 JOIN moz_places p ON p.id = v.place_id ORDER BY v.visit_date DESC",
            )
            .map_err(|e| db_error(&e))?;
        let mut rows = stmt.query([]).map_err(|e| db_error(&e))?;
        let mut out = Imported::default();
        while out.items.len() < cap {
            let Some(row) = rows.next().map_err(|e| db_error(&e))? else {
                break;
            };
            let raw: Option<String> = row.get(0).map_err(|e| db_error(&e))?;
            let title: Option<String> = row.get(1).map_err(|e| db_error(&e))?;
            let micros: i64 = row.get(2).map_err(|e| db_error(&e))?;
            match raw.as_deref().and_then(web_url) {
                Some(url) => out.items.push(ImportedVisit {
                    url,
                    title: title.unwrap_or_default(),
                    at_unix: micros / 1_000_000,
                }),
                None => out.skipped += 1,
            }
        }
        Ok(out)
    })
}
