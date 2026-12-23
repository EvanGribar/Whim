from pathlib import Path


def solve(wd: Path):
    p = wd / "src/tools.rs"
    s = p.read_text()
    old = "if nl == Newline::CrLf && !old.contains('\\n') && !new.contains(\"\\r\\n\") {"
    assert old in s
    p.write_text(s.replace(old, "if nl == Newline::CrLf && (converted || !old.contains('\\n')) && !new.contains(\"\\r\\n\") {"))
