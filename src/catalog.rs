//! Bounded, on-demand source outlines. Cache names and positions, never bodies.
use crate::{
    agent::prepare_whim_dir,
    fileio, text,
    walk::{self, WalkStats},
    workspace::Workspace,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant, UNIX_EPOCH};

const OUTPUT_LIMIT: usize = 4096;
const CACHE_LIMIT: u64 = 8 * 1024 * 1024;
const FILE_LIMIT: u64 = 512 * 1024;

#[derive(Serialize, Deserialize)]
struct Outline {
    size: u64,
    modified: u128,
    symbols: Vec<(usize, String)>,
    imports: Vec<String>,
    test: bool,
}
type Index = BTreeMap<String, Outline>;

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            w.len() > 1
                && !matches!(
                    *w,
                    "src"
                        | "lib"
                        | "mod"
                        | "test"
                        | "tests"
                        | "rs"
                        | "ts"
                        | "py"
                        | "js"
                        | "go"
                        | "java"
                        | "spec"
                        | "tsx"
                        | "jsx"
                        | "from"
                        | "use"
                        | "import"
                        | "crate"
                        | "super"
                        | "pub"
                )
        })
        .map(str::to_lowercase)
}

fn scan(path: &str, source: &str, re: &Regex, size: u64, modified: u128) -> Outline {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();
    let mut test = path
        .split(['/', '.', '_', '-'])
        .any(|w| matches!(w, "tests" | "test" | "spec" | "__tests__"))
        || path.ends_with("Test.java");
    for (i, raw) in source.lines().enumerate() {
        let line = raw.trim_start();
        if line.starts_with("#[test]")
            || line.starts_with("def test_")
            || line.starts_with("test(")
            || line.starts_with("it(")
        {
            test = true;
        }
        if imports.len() < 64
            && (line.starts_with("import ")
                || line.starts_with("from ")
                || line.starts_with("use ")
                || line.starts_with("#include "))
        {
            imports.extend(words(text::head(line, 256)).take(64 - imports.len()));
        }
        if symbols.len() < 80
            && let Some(c) = re.captures(text::head(line, 256))
        {
            symbols.push((i + 1, c[1].to_string()));
        }
    }
    Outline {
        size,
        modified,
        symbols,
        imports,
        test,
    }
}

pub(crate) struct Catalog {
    files: Index,
    pub scanned: usize,
    pub reused: usize,
    pub partial: bool,
}

impl Catalog {
    pub fn build(ws: &Workspace, persist: bool) -> Result<Self, String> {
        let cache = if persist {
            let dir = prepare_whim_dir(ws).map_err(|e| e.to_string())?;
            if dir.canonicalize().map_err(|e| e.to_string())? != dir {
                return Err("refusing linked cache directory".into());
            }
            Some(dir.join("outline-v1.json"))
        } else {
            None
        };
        let mut previous: Index = cache
            .as_ref()
            .and_then(|p| {
                let (file, meta) = ws.open_file(p).ok()?;
                if meta.len() > CACHE_LIMIT {
                    return None;
                }
                serde_json::from_reader(std::io::BufReader::new(file.take(CACHE_LIMIT))).ok()
            })
            .unwrap_or_default();
        let re=Regex::new(r"^(?:(?:pub(?:\([^)]*\))?|public|private|protected|export|default|async|static|unsafe|abstract|final|open)\s+)*(?:fn|def|struct|enum|interface|class|trait|mod|type|const|function|func(?:\s+\([^)]*\))?|record)\s+([A-Za-z_$][\w$]{0,95})\b").unwrap();
        let mut result = Self {
            files: Index::new(),
            scanned: 0,
            reused: 0,
            partial: false,
        };
        let mut stats = WalkStats::default();
        let mut budget = 64 * 1024 * 1024u64;
        let mut entries = 0;
        walk::walk_entries(
            ws,
            ws.root(),
            20_000,
            Some(Instant::now() + Duration::from_secs(5)),
            &mut stats,
            |f, e| {
                let ext = Path::new(&f.rel)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                if !matches!(
                    ext,
                    "rs" | "py"
                        | "ts"
                        | "tsx"
                        | "js"
                        | "jsx"
                        | "go"
                        | "java"
                        | "cs"
                        | "rb"
                        | "cpp"
                        | "c"
                        | "h"
                        | "kt"
                        | "swift"
                        | "php"
                ) {
                    return true;
                }
                let Ok(meta) = e.metadata() else {
                    result.partial = true;
                    return true;
                };
                if e.path_is_symlink() || meta.len() > FILE_LIMIT {
                    result.partial = true;
                    return true;
                }
                let stamp = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos());
                let outline = if let Some(old) = previous
                    .remove(&f.rel)
                    .filter(|o| stamp != 0 && o.modified == stamp && o.size == meta.len())
                {
                    result.reused += 1;
                    old
                } else {
                    if meta.len() > budget {
                        result.partial = true;
                        return false;
                    }
                    budget -= meta.len();
                    let Ok((file, _)) = ws.open_file(&f.real) else {
                        result.partial = true;
                        return true;
                    };
                    let mut source = String::new();
                    if file
                        .take(FILE_LIMIT + 1)
                        .read_to_string(&mut source)
                        .is_err()
                        || source.len() as u64 != meta.len()
                        || source.contains('\0')
                    {
                        result.partial = true;
                        return true;
                    }
                    result.scanned += 1;
                    scan(&f.rel, &source, &re, meta.len(), stamp)
                };
                entries += outline.symbols.len() + outline.imports.len();
                result.files.insert(f.rel, outline);
                if entries > 80_000 {
                    result.partial = true;
                    return false;
                }
                true
            },
        );
        result.partial |= stats.truncated;
        if let Some(cache) = cache
            && (result.scanned > 0 || !previous.is_empty())
        {
            let data = serde_json::to_vec(&result.files).map_err(|e| e.to_string())?;
            if data.len() as u64 <= CACHE_LIMIT {
                fileio::atomic_write(ws, &cache, &data).map_err(|e| e.to_string())?;
            }
        }
        Ok(result)
    }

    pub fn render(&self, query: &str, tests: bool) -> String {
        let terms: HashSet<_> = words(query).take(64).collect();
        let mut dependencies = HashSet::new();
        let paths: HashSet<_> = query.split_whitespace().take(64).collect();
        for &path in &paths {
            if !tests && let Some(o) = self.files.get(path) {
                dependencies.extend(o.imports.iter().map(String::as_str));
            }
        }
        let mut ranked = Vec::new();
        for (path, o) in &self.files {
            if tests && !o.test {
                continue;
            }
            let mut score = 0;
            let mut reason = "path";
            for word in words(path) {
                if terms.contains(&word) {
                    score += 10;
                }
                if !tests && dependencies.contains(word.as_str()) {
                    score += 3;
                }
            }
            if o.imports.iter().any(|s| terms.contains(s)) {
                score += 9;
                reason = "import";
            }
            if o.symbols.iter().any(|(_, name)| {
                terms.contains(&name.to_lowercase()) || words(name).any(|w| terms.contains(&w))
            }) {
                score += 6;
                reason = "symbol";
            }
            if tests && paths.contains(path.as_str()) {
                score += 20;
                reason = "inline tests";
            }
            if !tests || score > 0 {
                ranked.push((std::cmp::Reverse(score), path, o, reason));
            }
        }
        ranked.sort_by_key(|r| (r.0, r.1));
        let mut result = String::new();
        if self.partial {
            result.push_str("[partial index]\n");
        }
        for (_, path, o, reason) in ranked {
            let mut line = if tests {
                format!("{path} ({reason})")
            } else {
                path.clone()
            };
            if !tests {
                let mut symbols: Vec<_> = o.symbols.iter().collect();
                symbols.sort_by_key(|(_, n)| !terms.contains(&n.to_lowercase()));
                for (pos, name) in symbols.into_iter().take(12) {
                    line.push_str(&format!(" {name}@{pos}"));
                }
            }
            if result.len() + line.len() + 1 > OUTPUT_LIMIT - 20 {
                result.push_str("[more omitted]\n");
                break;
            }
            result.push_str(&line);
            result.push('\n');
        }
        if tests && !result.contains(" (") {
            result.push_str("No matches. Run the full suite.\n");
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_and_ranked() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::new(d.path()).unwrap();
        let write = |p: &str, s: &str| std::fs::write(d.path().join(p), s).unwrap();
        write(
            "billing.py",
            "def charge(): pass\ndef new(): pass\nimport misc",
        );
        write(
            "test_card.py",
            "from billing import charge\ndef test_payment(): pass",
        );
        write("test_misc.py", "def test_misc(): pass\ndef new(): pass");
        let first = Catalog::build(&ws, true).unwrap();
        assert_eq!(first.scanned, 3);
        assert!(first.render("charge", false).contains("charge@1"));
        assert_eq!(first.render("billing.py", true), "test_card.py (import)\n");
        let second = Catalog::build(&ws, true).unwrap();
        assert_eq!(second.reused, 3);
        write("billing.py", "def refund(): pass\n");
        std::fs::remove_file(d.path().join("test_misc.py")).unwrap();
        let third = Catalog::build(&ws, true).unwrap();
        assert_eq!((third.scanned, third.reused), (1, 1));
        assert!(
            third
                .render("refund", false)
                .starts_with("billing.py refund@1")
        );
    }
}
