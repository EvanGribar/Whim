"""Simple text statistics."""
import re

WORD = re.compile(r"[A-Za-z']+")


def words(text):
    return WORD.findall(text)


def word_count(text):
    return len(words(text))


def line_count(text):
    if not text:
        return 0
    return text.count("\n") + (0 if text.endswith("\n") else 1)
