from pathlib import Path


def solve(wd: Path):
    p = wd / "ledgerly/importer.py"
    p.write_text(p.read_text().replace('config.get_float("import", "retry_backoff")', 'config.get_duration("import", "retry_backoff")'))
