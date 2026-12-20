import io
from textstats import stats, cli

def test_top_words_basic():
    assert stats.top_words("b a B c a b", 2) == [("b", 3), ("a", 2)]

def test_top_words_ties_alpha():
    assert stats.top_words("z y x", 2) == [("x", 1), ("y", 1)]

def test_top_words_n_larger():
    assert stats.top_words("Hi hi", 5) == [("hi", 2)]

def test_cli_top(tmp_path):
    p = tmp_path / "t.txt"
    p.write_text("The cat and the hat. The end\n")
    out = io.StringIO()
    assert cli.main([str(p), "--top", "2"], out=out) == 0
    assert out.getvalue() == "words: 7\nthe: 3\nand: 1\n"

def test_cli_unchanged(tmp_path):
    p = tmp_path / "t.txt"
    p.write_text("one two\nthree\n")
    out = io.StringIO()
    assert cli.main([str(p), "--lines"], out=out) == 0
    assert out.getvalue() == "words: 3\nlines: 2\n"
