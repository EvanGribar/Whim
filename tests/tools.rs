//! Regression tests for the tool plane, including the PR #2 review findings.

use std::fs;

use serde_json::{Value, json};
use whim::context::ObservationStore;
use whim::jobs::JobStore;
use whim::permissions::{Approval, Mode, PermissionPolicy};
use whim::tools::{ErrorClass, Limits, ToolEnv, ToolOutput, ToolRegistry, default_registry};
use whim::workspace::Workspace;

struct Fx {
    _dir: tempfile::TempDir,
    ws: Workspace,
    limits: Limits,
    obs: ObservationStore,
    jobs: JobStore,
    reg: ToolRegistry,
    perms: PermissionPolicy,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        Fx {
            _dir: dir,
            ws,
            limits: Limits::default(),
            obs: ObservationStore::new(None, 4000),
            jobs: JobStore::default(),
            reg: default_registry(),
            perms: PermissionPolicy::allow_all(),
        }
    }
    fn run(&mut self, tool: &str, args: Value) -> ToolOutput {
        let env = ToolEnv {
            ws: &self.ws,
            limits: &self.limits,
            obs: &self.obs,
            jobs: &self.jobs,
            cancel: None,
        };
        self.reg.execute(&env, &mut self.perms, tool, &args)
    }
    fn path(&self, rel: &str) -> std::path::PathBuf {
        self.ws.root().join(rel)
    }
}

#[test]
fn core_schema_is_compact_and_exposes_load_tools() {
    let fx = Fx::new();
    let schemas = fx.reg.active_schemas();
    let names: Vec<&str> = schemas
        .iter()
        .map(|s| s["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["read", "edit", "write", "find", "exec", "job", "load_tools"]
    );
    let load = &schemas[6]["function"]["description"];
    assert!(
        load.as_str().unwrap().contains("read_obs"),
        "optional tools must be discoverable: {load}"
    );
    let size = serde_json::to_string(&schemas).unwrap().len();
    assert!(size < 2000, "core schema grew to {size} bytes");
}

#[test]
fn write_read_edit_roundtrip() {
    let mut fx = Fx::new();
    assert!(
        fx.run(
            "write",
            json!({"path": "src/calc.py", "content": "def add(a, b):\n    return a - b\n"})
        )
        .ok
    );
    let r = fx.run("read", json!({"path": "src/calc.py"}));
    assert!(r.ok, "{}", r.text);
    assert!(r.text.contains("2:     return a - b"));
    let e = fx.run(
        "edit",
        json!({"path": "src/calc.py", "old": "return a - b", "new": "return a + b"}),
    );
    assert!(e.ok, "{}", e.text);
    assert!(e.text.contains("+    return a + b"));
    assert!(
        fs::read_to_string(fx.path("src/calc.py"))
            .unwrap()
            .contains("return a + b")
    );
}

#[test]
fn read_accepts_numeric_strings_and_rejects_garbage() {
    let mut fx = Fx::new();
    fs::write(fx.path("a.txt"), "1\n2\n3\n4\n").unwrap();
    let r = fx.run("read", json!({"path": "a.txt", "start": "2", "end": 3.0}));
    assert!(r.ok, "{}", r.text);
    assert!(r.text.contains("2: 2") && r.text.contains("3: 3") && !r.text.contains("4: 4"));
    let bad = fx.run("read", json!({"path": "a.txt", "start": "two"}));
    assert_eq!(bad.error_class, ErrorClass::InvalidArgs);
    let notobj = fx.run("read", json!(["a.txt"]));
    assert_eq!(notobj.error_class, ErrorClass::InvalidArgs);
}

#[test]
fn read_bounds_huge_lines_and_reports_binary() {
    let mut fx = Fx::new();
    let mut big = "x".repeat(1_000_000);
    big.push_str("\nsecond\n");
    fs::write(fx.path("min.js"), &big).unwrap();
    let r = fx.run("read", json!({"path": "min.js"}));
    assert!(r.ok);
    assert!(r.text.len() < 5000, "read returned {} bytes", r.text.len());
    assert!(r.text.contains("[line truncated]"));
    assert!(r.text.contains("2: second"));
    fs::write(fx.path("bin"), b"\x7fELF\x00\x00\x01").unwrap();
    assert_eq!(
        fx.run("read", json!({"path": "bin"})).error_class,
        ErrorClass::Binary
    );
}

#[test]
fn read_missing_suggests_siblings() {
    let mut fx = Fx::new();
    fs::write(fx.path("defaults.ini"), "[app]\n").unwrap();
    let r = fx.run("read", json!({"path": "default.ini"}));
    assert_eq!(r.error_class, ErrorClass::NotFound);
    assert!(r.text.contains("defaults.ini"));
}

#[test]
fn edit_miss_and_ambiguous_are_actionable() {
    let mut fx = Fx::new();
    fs::write(
        fx.path("app.py"),
        "def greet(name):\n    print('hello', name)\n    return True\n",
    )
    .unwrap();
    let e = fx.run(
        "edit",
        json!({"path": "app.py", "old": "def greet(name):\n    print('hi', name)", "new": "pass"}),
    );
    assert_eq!(e.error_class, ErrorClass::EditMiss);
    assert!(e.text.contains("Closest region"), "{}", e.text);
    assert!(e.text.contains("print('hello', name)"));
    fs::write(fx.path("dup.py"), "x = 1\ny = 2\nx = 1\n").unwrap();
    let a = fx.run(
        "edit",
        json!({"path": "dup.py", "old": "x = 1", "new": "x = 2"}),
    );
    assert_eq!(a.error_class, ErrorClass::EditAmbiguous);
    assert!(a.text.contains("L1") && a.text.contains("L3") && a.text.contains("all: true"));
}

#[test]
fn several_edits_to_a_file_are_made_together_or_not_at_all() {
    let mut fx = Fx::new();
    let body = "import a\n\ndef f():\n    return a.x\n\ndef g():\n    return a.x\n";
    fs::write(fx.path("m.py"), body).unwrap();
    let r = fx.run(
        "edit",
        json!({"path": "m.py", "old": "def g():\n    return a.x", "new": "def g():\n    return b.y", "more": [
            {"old": "import a\n", "new": "import a\nimport b\n"},
            // Matches only because the first edit changed the other one.
            {"old": "return a.x", "new": "return a.z"},
        ]}),
    );
    assert!(r.ok && r.mutated, "{}", r.text);
    assert!(r.text.starts_with("edited m.py (3 edits)\n"), "{}", r.text);
    // Lines are those of the finished file: the import moved g down.
    assert!(r.text.contains("@@ m.py L7 @@\n-def g():"), "{}", r.text);
    let edited = "import a\nimport b\n\ndef f():\n    return a.z\n\ndef g():\n    return b.y\n";
    assert_eq!(fs::read_to_string(fx.path("m.py")).unwrap(), edited);

    let r = fx.run(
        "edit",
        json!({"path": "m.py", "old": "import b\n", "new": "", "more": [{"old": "nope()", "new": ""}]}),
    );
    assert_eq!(r.error_class, ErrorClass::EditMiss);
    assert!(
        r.text
            .starts_with("error: edit 2 of 2 failed, so none was made: 'old' not found"),
        "{}",
        r.text
    );
    for more in [
        json!("x"),
        json!(["x"]),
        json!([{"old": "import a"}]),
        json!([{"old": "", "new": "x"}]),
    ] {
        let args = json!({"path": "m.py", "old": "import b\n", "new": "", "more": more});
        let r = fx.run("edit", args);
        assert_eq!(r.error_class, ErrorClass::InvalidArgs, "{}", r.text);
    }
    assert_eq!(fs::read_to_string(fx.path("m.py")).unwrap(), edited);
}

#[test]
fn edit_can_replace_every_match() {
    let mut fx = Fx::new();
    let mut edit = |body: &str, args: serde_json::Value| {
        fs::write(fx.path("a.txt"), body).unwrap();
        let mut full = json!({"path": "a.txt", "all": true});
        full.as_object_mut()
            .unwrap()
            .extend(args.as_object().unwrap().clone());
        let r = fx.run("edit", full);
        (r.text, fs::read_to_string(fx.path("a.txt")).unwrap())
    };
    let (text, after) = edit("n = 1\r\nm = n\r\n", json!({"old": "n", "new": "num"}));
    assert_eq!(after, "num = 1\r\nm = num\r\n");
    assert!(text.contains("(and 1 more like this)"), "{text}");
    // Matches that could overlap, and a single match.
    assert_eq!(edit("aaaaa", json!({"old": "aa", "new": "b"})).1, "bba");
    assert_eq!(edit("abc", json!({"old": "b", "new": ""})).1, "ac");
    let (text, after) = edit("abc", json!({"old": "x", "new": ""}));
    assert!(text.contains("not found") && after == "abc", "{text}");
}

#[test]
fn edit_size_limits_and_report_are_bounded() {
    let mut fx = Fx::new();
    // UTF-16 text can be longer as UTF-8 than the file: over the limit now,
    // but not after the edit.
    let n = 8 * 1024 * 1024 / 3;
    let mut data = vec![0xff, 0xfe];
    for u in "\u{754c}"
        .repeat(n)
        .encode_utf16()
        .chain("END".encode_utf16())
    {
        data.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(fx.path("u16.txt"), &data).unwrap();
    let r = fx.run("edit", json!({"path": "u16.txt", "old": "END", "new": ""}));
    assert!(r.ok, "{}", r.text);

    // Replacing every match may not multiply a small file without limit.
    fs::write(fx.path("a.txt"), "a".repeat(500_000)).unwrap();
    let r = fx.run(
        "edit",
        json!({"path": "a.txt", "old": "a", "new": "b".repeat(60_000), "all": true}),
    );
    assert_eq!(r.error_class, ErrorClass::TooLarge, "{}", r.text);

    // One long line, many edits.
    let line: String = (0..200)
        .map(|i| format!("<{i}>{}", "x".repeat(5_000)))
        .collect();
    fs::write(fx.path("min.js"), line).unwrap();
    let more: Vec<_> = (1..200)
        .map(|i| json!({"old": format!("<{i}>"), "new": "<>"}))
        .collect();
    let r = fx.run(
        "edit",
        json!({"path": "min.js", "old": "<0>", "new": "<>", "more": more}),
    );
    assert!(r.ok && r.text.len() < 150_000, "{}", r.text.len());
    assert!(r.text.contains("more edits not shown)"));
}

#[test]
fn a_file_that_changes_during_approval_is_not_written() {
    let mut fx = Fx::new();
    let path = fx.path("a.txt");
    for touched in [true, false] {
        fs::write(&path, "x\n").unwrap();
        let p = path.clone();
        fx.perms =
            PermissionPolicy::new(Mode::Deny, Mode::Ask).with_approver(Box::new(move |_, _, _| {
                if touched {
                    fs::write(&p, "x\nx\n").unwrap();
                }
                Approval::Once
            }));
        let r = fx.run(
            "edit",
            json!({"path": "a.txt", "old": "x", "new": "y", "all": true}),
        );
        assert_eq!(r.ok, !touched, "{}", r.text);
        let expected = if touched { "x\nx\n" } else { "y\n" };
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    }
}

#[test]
fn edit_repairs_a_uniform_indentation_slip() {
    let mut fx = Fx::new();
    let src =
        "class A:\n    def f(self):\n        return 1\n\n    def g(self):\n        return 2\n";
    let mut edit = |body: &str, old: &str, new: &str| {
        fs::write(fx.path("a.py"), body).unwrap();
        let r = fx.run("edit", json!({"path": "a.py", "old": old, "new": new}));
        (r, fs::read_to_string(fx.path("a.py")).unwrap())
    };

    // Indentation missing from every line.
    let (r, after) = edit(
        src,
        "def f(self):\n    return 1\n",
        "def f(self):\n\n    return 10\n",
    );
    assert!(r.text.contains("indentation adjusted"), "{}", r.text);
    assert_eq!(
        after,
        src.replace("        return 1\n", "\n        return 10\n")
    );

    // Extra indentation on every line, in a CRLF file.
    let crlf = src.replace('\n', "\r\n");
    let (r, after) = edit(
        &crlf,
        "        def g(self):\n            return 2",
        "        def g(self):\n            return 20",
    );
    assert!(r.ok, "{}", r.text);
    assert_eq!(after, crlf.replace("return 2\r", "return 20\r"));

    // Deleting whole lines leaves no empty line behind.
    let (r, after) = edit(&crlf, "def f(self):\n    return 1\n", "");
    assert!(r.ok, "{}", r.text);
    assert_eq!(
        after,
        crlf.replace("    def f(self):\r\n        return 1\r\n", "")
    );

    // Not a uniform shift, or `new` is already right: still a miss, file untouched.
    for (old, new) in [
        (
            "def f(self):\n      return 1",
            "def f(self):\n      return 3",
        ),
        (
            "def f(self):\n    return 1",
            "    def f(self):\n        return 3",
        ),
        (
            "        def g(self):\n            return 2",
            "  def g(self):\n    return 3",
        ),
    ] {
        let (r, after) = edit(src, old, new);
        assert_eq!(r.error_class, ErrorClass::EditMiss, "{}", r.text);
        assert_eq!(after, src);
    }

    // Two places would match once shifted.
    let twice = "if a:\n    x()\n    y()\nif b:\n    x()\n    y()\n";
    let (r, after) = edit(twice, "  x()\n  y()", "  z()");
    assert_eq!(r.error_class, ErrorClass::EditMiss, "{}", r.text);
    assert_eq!(after, twice);
}

#[test]
fn edit_preserves_crlf_bom_invalid_bytes_and_unrelated_content() {
    let mut fx = Fx::new();
    // UTF-8 BOM + CRLF + an invalid byte far from the edit.
    let original: &[u8] = b"\xEF\xBB\xBFfirst\r\ndef f():\r\n    return 1\r\nlatin1: \xE9\r\n";
    fs::write(fx.path("w.py"), original).unwrap();
    let e = fx.run(
        "edit",
        json!({"path": "w.py", "old": "def f():\n    return 1", "new": "def f():\n    return 2"}),
    );
    assert!(e.ok, "{}", e.text);
    let after = fs::read(fx.path("w.py")).unwrap();
    assert_eq!(
        after,
        b"\xEF\xBB\xBFfirst\r\ndef f():\r\n    return 2\r\nlatin1: \xE9\r\n"
    );
}

#[test]
fn edit_preserves_utf16() {
    let mut fx = Fx::new();
    let mut data = vec![0xFF, 0xFE];
    for u in "name = \"é\"\r\n".encode_utf16() {
        data.extend_from_slice(&u.to_le_bytes());
    }
    fs::write(fx.path("u16.txt"), &data).unwrap();
    assert!(
        fx.run("edit", json!({"path": "u16.txt", "old": "é", "new": "ü"}))
            .ok
    );
    let after = fs::read(fx.path("u16.txt")).unwrap();
    assert_eq!(&after[..2], &[0xFF, 0xFE]);
    let units: Vec<u16> = after[2..]
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    assert_eq!(String::from_utf16(&units).unwrap(), "name = \"ü\"\r\n");
}

#[cfg(unix)]
#[test]
fn edit_and_write_preserve_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let mut fx = Fx::new();
    fs::write(fx.path("run.sh"), "#!/bin/sh\necho a\n").unwrap();
    fs::set_permissions(fx.path("run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
    assert!(
        fx.run(
            "edit",
            json!({"path": "run.sh", "old": "echo a", "new": "echo b"})
        )
        .ok
    );
    assert_eq!(
        fs::metadata(fx.path("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
    assert!(
        fx.run(
            "write",
            json!({"path": "run.sh", "content": "#!/bin/sh\necho c\n"})
        )
        .ok
    );
    assert_eq!(
        fs::metadata(fx.path("run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
}

#[test]
fn write_keeps_existing_crlf_style() {
    let mut fx = Fx::new();
    fs::write(fx.path("c.txt"), "a\r\nb\r\n").unwrap();
    assert!(
        fx.run("write", json!({"path": "c.txt", "content": "x\ny\n"}))
            .ok
    );
    assert_eq!(fs::read(fx.path("c.txt")).unwrap(), b"x\r\ny\r\n");
}

#[cfg(unix)]
#[test]
fn write_does_not_use_predictable_temp_or_follow_planted_link() {
    let mut fx = Fx::new();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.txt");
    fs::write(&victim, "untouched").unwrap();
    // The old Python implementation wrote to `.<name>.whim.tmp`; plant a link there.
    std::os::unix::fs::symlink(&victim, fx.path(".target.txt.whim.tmp")).unwrap();
    assert!(
        fx.run("write", json!({"path": "target.txt", "content": "new"}))
            .ok
    );
    assert_eq!(fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(fs::read_to_string(fx.path("target.txt")).unwrap(), "new");
}

#[test]
fn edit_miss_keeps_first_best_window_with_unicode_and_short_lines() {
    let mut fx = Fx::new();
    let body = "unrelated\n    \u{03b1}\n\n  abcde\nother\n\u{03b1}\n\nabcde\n";
    fs::write(fx.path("w"), body).unwrap();
    let out = fx.run(
        "edit",
        json!({"path":"w", "old":"\u{03b1}\n\nabcdf", "new":"x"}),
    );
    assert_eq!(out.error_class, ErrorClass::EditMiss);
    assert!(out.text.contains("~91% similar) near L2:"), "{}", out.text);
    assert_eq!(fs::read_to_string(fx.path("w")).unwrap(), body);
}

#[test]
fn find_and_read_keep_lines_across_the_binary_probe() {
    let mut fx = Fx::new();
    let size = whim::fileio::BINARY_SNIFF_BYTES;
    let mut data = b"\xef\xbb\xbffirst\r\n".to_vec();
    data.resize(size - 1, b'x');
    data.extend_from_slice("\u{00e9}nd\r\nlast\n".as_bytes());
    fs::write(fx.path("w"), &data).unwrap();
    let found = fx.run("find", json!({"pattern":"first|x\u{00e9}nd$|last"}));
    assert!(found.text.starts_with("w:1:"), "{}", found.text);
    assert!(found.text.contains("w:2:"), "{}", found.text);
    assert!(
        found.text.ends_with("x\u{00e9}nd\nw:3: last"),
        "{}",
        found.text
    );
    let read = fx.run("read", json!({"path":"w"}));
    assert!(read.text.contains("1: first\n"), "{}", read.text);
    assert!(read.text.contains("3: last"), "{}", read.text);
    data[size - 1] = 0;
    fs::write(fx.path("w"), data).unwrap();
    let skipped = fx.run("find", json!({"pattern":"first"}));
    assert_eq!(skipped.error_class, ErrorClass::EmptySearch);
    assert!(skipped.text.contains("1 binary file(s) skipped"));
}

#[test]
fn find_caps_fallback_hints_but_counts_normal_listings() {
    let mut fx = Fx::new();
    fs::create_dir(fx.path("empty")).unwrap();
    for i in 0..9 {
        fs::write(fx.path(&format!("{i}.txt")), "hit\n").unwrap();
    }
    for args in [
        json!({"path":"empty","glob":"*.txt"}),
        json!({"path":"empty","pattern":"hit"}),
    ] {
        let out = fx.run("find", args);
        assert_eq!(out.error_class, ErrorClass::EmptySearch);
        assert!(out.text.contains("elsewhere (first few)"), "{}", out.text);
        assert!(out.text.contains("4.txt"));
        assert!(!out.text.contains("5.txt"));
    }
    fx.limits.max_search_hits = 3;
    let list = fx.run("find", json!({"glob":"*.txt"}));
    assert_eq!(list.text, "0.txt\n1.txt\n2.txt\n...(6 more files)");
    let hits = fx.run("find", json!({"pattern":"hit"}));
    assert!(hits.text.contains("capped at 3 hits"));
    assert!(!hits.text.contains("3.txt"));
}

#[test]
fn find_glob_regex_gitignore_and_empty_hint() {
    let mut fx = Fx::new();
    fs::create_dir_all(fx.path("docs/migrations")).unwrap();
    fs::write(
        fx.path("docs/migrations/2025-auth.md"),
        "Migrate /v1/legacy-auth -> /v2/token\n",
    )
    .unwrap();
    fs::create_dir_all(fx.path(".git")).unwrap();
    fs::write(fx.path(".git/config"), "legacy-auth ignored\n").unwrap();
    fs::create_dir_all(fx.path("build")).unwrap();
    fs::write(fx.path("build/gen.md"), "legacy-auth generated\n").unwrap();
    fs::write(fx.path(".gitignore"), "build/\n").unwrap();

    let hit = fx.run("find", json!({"pattern": "legacy-auth"}));
    assert!(hit.ok, "{}", hit.text);
    assert!(hit.text.contains("docs/migrations/2025-auth.md:1:"));
    assert!(
        !hit.text.contains(".git/") && !hit.text.contains("build/"),
        "{}",
        hit.text
    );

    let glob = fx.run("find", json!({"glob": "*.md"}));
    assert_eq!(glob.text.trim(), "docs/migrations/2025-auth.md");

    let miss = fx.run("find", json!({"pattern": "does_not_exist_xyz"}));
    assert!(miss.ok);
    assert_eq!(miss.error_class, ErrorClass::EmptySearch);
    assert!(miss.text.contains("Sample files"));
}

/// Stage 3 evaluation, task explore-01: the model searched `env/` for
/// `prod.json`, found nothing, and concluded the file did not exist. It was in
/// `config/`. An empty search in a subdirectory now names matches elsewhere.
#[test]
fn empty_find_in_subdirectory_points_to_matches_elsewhere() {
    let mut fx = Fx::new();
    fs::create_dir_all(fx.path("env")).unwrap();
    fs::create_dir_all(fx.path("config")).unwrap();
    fs::write(fx.path("env/active.txt"), "prod\n").unwrap();
    fs::write(fx.path("config/prod.json"), "{\"port\": 8443}\n").unwrap();

    let miss = fx.run("find", json!({"path": "env", "glob": "prod.json"}));
    assert_eq!(miss.error_class, ErrorClass::EmptySearch);
    assert!(miss.text.contains("under \"env\""), "{}", miss.text);
    assert!(miss.text.contains("config/prod.json"), "{}", miss.text);

    let miss = fx.run("find", json!({"path": "env", "pattern": "8443"}));
    assert!(miss.text.contains("config/prod.json:1:"), "{}", miss.text);

    // Nothing anywhere: no "elsewhere" section.
    let none = fx.run("find", json!({"path": "env", "glob": "nope.yaml"}));
    assert!(!none.text.contains("elsewhere"), "{}", none.text);
}

#[cfg(unix)]
#[test]
fn find_never_reads_through_symlinks_out_of_workspace() {
    let mut fx = Fx::new();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("id_rsa"), "PRIVATE KEY MATERIAL\n").unwrap();
    std::os::unix::fs::symlink(outside.path().join("id_rsa"), fx.path("innocent.txt")).unwrap();
    std::os::unix::fs::symlink(outside.path(), fx.path("linked_dir")).unwrap();
    fs::write(fx.path("real.txt"), "nothing here\n").unwrap();
    let r = fx.run("find", json!({"pattern": "PRIVATE KEY"}));
    assert!(!r.text.contains("PRIVATE KEY MATERIAL"), "{}", r.text);
    assert_eq!(r.error_class, ErrorClass::EmptySearch);
    let r = fx.run("read", json!({"path": "innocent.txt"}));
    assert_eq!(r.error_class, ErrorClass::PathBoundary);
}

#[cfg(unix)]
#[test]
fn find_skips_fifos_instead_of_hanging() {
    let mut fx = Fx::new();
    let c = std::ffi::CString::new(fx.path("pipe").to_str().unwrap()).unwrap();
    // SAFETY: valid C path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    fs::write(fx.path("a.txt"), "needle\n").unwrap();
    let r = fx.run("find", json!({"pattern": "needle"}));
    assert!(r.text.contains("a.txt:1: needle"));
}

#[test]
fn exec_is_denied_by_default_policy() {
    let mut fx = Fx::new();
    fx.perms = PermissionPolicy::default();
    let r = fx.run("exec", json!({"cmd": "echo hi"}));
    assert_eq!(r.error_class, ErrorClass::PermissionDenied);
    fx.perms = PermissionPolicy::new(Mode::Ask, Mode::Allow);
    assert_eq!(
        fx.run("exec", json!({"cmd": "echo hi"})).error_class,
        ErrorClass::PermissionDenied
    );
    fx.perms = PermissionPolicy::new(Mode::Allow, Mode::Deny);
    assert_eq!(
        fx.run("write", json!({"path": "x", "content": "y"}))
            .error_class,
        ErrorClass::PermissionDenied
    );
    assert!(!fx.path("x").exists());
}

#[cfg(unix)]
#[test]
fn exec_reports_exit_codes_and_bounded_output() {
    let mut fx = Fx::new();
    let r = fx.run("exec", json!({"cmd": "exit 3"}));
    assert_eq!(r.error_class, ErrorClass::ExecFail);
    assert_eq!(r.exit_code, Some(3));
    fx.limits.max_exec_output_bytes = 1024;
    let r = fx.run("exec", json!({"cmd": "yes | head -c 2000000"}));
    assert!(r.ok);
    assert!(r.text.contains("output truncated"));
    assert!(r.text.len() < 2000);
    let t = fx.run("exec", json!({"cmd": "sleep 5", "timeout": 0.2}));
    assert_eq!(t.error_class, ErrorClass::ExecTimeout);
}

#[test]
fn load_tools_activates_optional_tools() {
    let mut fx = Fx::new();
    assert!(!fx.reg.is_active("read_obs"));
    let r = fx.run("load_tools", json!({}));
    assert!(r.text.contains("read_obs"));
    let r = fx.run("load_tools", json!({"names": ["read_obs"]}));
    assert!(r.ok);
    assert!(fx.reg.is_active("read_obs"));
    let names: Vec<String> = fx
        .reg
        .active_schemas()
        .iter()
        .map(|s| s["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names.last().unwrap(), "read_obs");
    let r = fx.run("load_tools", json!({"names": ["nope"]}));
    assert_eq!(r.error_class, ErrorClass::ToolUnknown);
}

#[test]
fn unknown_tool_lists_available() {
    let mut fx = Fx::new();
    let r = fx.run("delete_everything", json!({}));
    assert_eq!(r.error_class, ErrorClass::ToolUnknown);
    assert!(r.text.contains("read, edit"));
}

// ---- Parity with the Python v0.1.0 test suite (tests/test_*.py at 5d54291) ----

#[test]
fn parity_parent_traversal_is_a_boundary_error() {
    let mut fx = Fx::new();
    for tool in ["read", "edit", "write"] {
        let r = fx.run(
            tool,
            json!({"path": "../secret.txt", "old": "a", "new": "b", "content": "x"}),
        );
        assert_eq!(
            r.error_class,
            ErrorClass::PathBoundary,
            "{tool}: {}",
            r.text
        );
    }
    assert_eq!(
        fx.run("find", json!({"pattern": "x", "path": ".."}))
            .error_class,
        ErrorClass::PathBoundary
    );
}

#[test]
fn parity_small_observation_stays_inline() {
    let mut store = ObservationStore::new(None, 200);
    let (text, id) = store.maybe_spill("short output");
    assert_eq!(text, "short output");
    assert!(id.is_none());
}

#[test]
fn parity_find_without_pattern_lists_files_with_cap() {
    let mut fx = Fx::new();
    for i in 0..100 {
        fs::write(fx.path(&format!("f{i:03}.txt")), "x").unwrap();
    }
    let r = fx.run("find", json!({"glob": "*.txt"}));
    assert!(r.ok);
    assert_eq!(r.text.lines().filter(|l| l.ends_with(".txt")).count(), 80);
    assert!(r.text.contains("...(20 more files)"), "{}", r.text);
}

#[test]
fn parity_read_pages_in_200_line_windows() {
    let mut fx = Fx::new();
    let body: String = (1..=450).map(|i| format!("line {i}\n")).collect();
    fs::write(fx.path("long.txt"), body).unwrap();
    let r = fx.run("read", json!({"path": "long.txt"}));
    assert!(
        r.text.starts_with("[long.txt L1-200/450]"),
        "{}",
        &r.text[..40]
    );
    assert!(r.text.contains("pass start=201"));
    let r = fx.run("read", json!({"path": "long.txt", "start": 401}));
    assert!(r.text.starts_with("[long.txt L401-450/450]"));
}

#[test]
fn read_always_advances_even_when_one_line_exceeds_the_page() {
    let mut fx = Fx::new();
    fx.limits.max_read_output_bytes = 100;
    fs::write(
        fx.path("wide.txt"),
        format!("{}\nsecond\n", "w".repeat(500)),
    )
    .unwrap();
    let r = fx.run("read", json!({"path": "wide.txt"}));
    assert!(r.text.starts_with("[wide.txt L1-1/2]"), "{}", r.text);
    assert!(r.text.ends_with("pass start=2)"), "{}", r.text);
    let r = fx.run("read", json!({"path": "wide.txt", "start": 2}));
    assert!(r.text.contains("2: second"), "{}", r.text);
}

#[test]
fn find_treats_empty_optional_arguments_as_unset() {
    let mut fx = Fx::new();
    fs::write(fx.path("a.txt"), "needle\n").unwrap();
    let r = fx.run("find", json!({"pattern": "needle", "glob": "", "path": ""}));
    assert!(r.ok && r.text.contains("a.txt:1"), "{}", r.text);
}

#[test]
fn stored_output_pages_like_a_file_and_never_hides_one() {
    let mut fx = Fx::new();
    let big: String = (1..=300).map(|i| format!("row {i}\n")).collect();
    let id = fx.obs.store(&big).unwrap();
    fx.limits.max_read_output_bytes = 500;
    let r = fx.run("read", json!({"path": id, "start": 100}));
    assert!(r.ok && r.text.len() < 600, "{}", r.text);
    let last = r.text.lines().rev().nth(1).unwrap();
    let n: usize = last.split(':').next().unwrap().parse().unwrap();
    assert_eq!(last, format!("{n}: row {n}"));
    assert!(r.text.ends_with(&format!("pass start={})", n + 1)));

    let r = fx.run("read", json!({"path": "obs_9999"}));
    assert_eq!(r.error_class, ErrorClass::NotFound);
    fs::write(fx.path(&id), "a real file\n").unwrap();
    let r = fx.run("read", json!({"path": id}));
    assert!(r.text.contains("a real file"), "{}", r.text);
}

#[test]
fn only_read_only_tools_can_run_concurrently() {
    let fx = Fx::new();
    fs::write(fx.ws.root().join("f.txt"), "keep\n").unwrap();
    for name in ["read", "find", "read_obs"] {
        assert!(fx.reg.is_parallel_safe(name), "{name}");
    }
    for name in ["edit", "write", "exec", "load_tools", "nope"] {
        assert!(!fx.reg.is_parallel_safe(name), "{name}");
    }
    let env = ToolEnv {
        ws: &fx.ws,
        limits: &fx.limits,
        obs: &fx.obs,
        jobs: &fx.jobs,
        cancel: None,
    };
    // The shared-reference path refuses side-effecting tools, so it can never
    // bypass the permission check that `execute` applies.
    let out = fx.reg.execute_read_only(
        &env,
        "write",
        &json!({"path": "f.txt", "content": "clobbered"}),
    );
    assert!(!out.ok);
    assert_eq!(out.error_class, ErrorClass::Internal);
    let out = fx
        .reg
        .execute_read_only(&env, "exec", &json!({"cmd": "echo hi"}));
    assert!(!out.ok);
    assert_eq!(
        fs::read_to_string(fx.ws.root().join("f.txt")).unwrap(),
        "keep\n"
    );
    let out = fx
        .reg
        .execute_read_only(&env, "read", &json!({"path": "f.txt"}));
    assert!(out.ok && out.text.contains("keep"), "{}", out.text);
}

#[test]
fn background_commands_can_be_watched_and_fail_early() {
    let mut fx = Fx::new();
    let r = fx.run(
        "exec",
        json!({"cmd": "echo boom&& exit 4", "background": true}),
    );
    assert!(
        !r.ok && r.text.contains("exit 4") && r.text.contains("boom"),
        "{}",
        r.text
    );

    let long = if cfg!(windows) {
        "echo ready&& ping -n 30 127.0.0.1 >nul"
    } else {
        "echo ready; sleep 30"
    };
    let r = fx.run("exec", json!({"cmd": long, "background": "true"}));
    assert!(r.ok && r.text.starts_with("job2 is running"), "{}", r.text);
    let r = fx.run("job", json!({"id": "job2", "until": "ready"}));
    assert!(r.ok && !r.text.contains("not appeared"), "{}", r.text);
    let r = fx.run("job", json!({"id": "job2", "until": "never", "wait": 0.1}));
    assert!(r.text.contains("\"never\" has not appeared"), "{}", r.text);
    let r = fx.run("job", json!({}));
    assert!(r.text.contains("job1 ended") && r.text.contains("job2 is running"));
    let r = fx.run("job", json!({"id": "job2", "stop": true}));
    assert!(r.ok && !r.text.contains("is running"), "{}", r.text);
    assert_eq!(fx.jobs.running(), 0);
    let r = fx.run("job", json!({"id": "job7"}));
    assert_eq!(r.error_class, ErrorClass::NotFound);
}

#[test]
fn background_commands_need_the_same_permission() {
    let mut fx = Fx::new();
    fx.perms = PermissionPolicy::new(Mode::Deny, Mode::Allow);
    let r = fx.run("exec", json!({"cmd": "echo x", "background": true}));
    assert_eq!(r.error_class, ErrorClass::PermissionDenied);
    assert!(fx.jobs.list().is_empty());
}
