import io

from textstats import stats, cli


def test_word_count():
    assert stats.word_count("Hello, world! It's fine.") == 4


def test_line_count():
    assert stats.line_count("") == 0
    assert stats.line_count("a\nb") == 2
    assert stats.line_count("a\nb\n") == 2


def test_cli_lines(tmp_path):
    p = tmp_path / "t.txt"
    p.write_text("one two\nthree\n")
    out = io.StringIO()
    assert cli.main([str(p), "--lines"], out=out) == 0
    assert out.getvalue() == "words: 3\nlines: 2\n"
