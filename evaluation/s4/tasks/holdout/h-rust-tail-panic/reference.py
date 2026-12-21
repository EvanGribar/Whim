def solve(wd):
    p = wd / "src/text.rs"
    p.write_text(p.read_text().replace("    &s[s.len().saturating_sub(max)..]\n", "    &s[ceil_boundary(s, s.len().saturating_sub(max))..]\n"))
