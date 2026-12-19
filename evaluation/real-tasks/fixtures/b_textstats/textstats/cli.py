"""Command line entry point: python -m textstats.cli FILE [options]."""
import argparse
import sys

from . import stats


def build_parser():
    parser = argparse.ArgumentParser(prog="textstats")
    parser.add_argument("file")
    parser.add_argument("--lines", action="store_true", help="print the line count")
    return parser


def main(argv=None, out=sys.stdout):
    args = build_parser().parse_args(argv)
    with open(args.file, encoding="utf-8") as f:
        text = f.read()
    print(f"words: {stats.word_count(text)}", file=out)
    if args.lines:
        print(f"lines: {stats.line_count(text)}", file=out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
