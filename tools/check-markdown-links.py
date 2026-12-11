#!/usr/bin/env python3
"""Check local links and images in PocketHLE Markdown documents."""

import os
import posixpath
import subprocess
import sys
import unicodedata
from functools import cache
from html.parser import HTMLParser
from pathlib import Path, PurePosixPath
from urllib.parse import unquote, urlsplit

from markdown_it import MarkdownIt


HEADINGS = {"h1", "h2", "h3", "h4", "h5", "h6"}
LINK_ATTRIBUTES = {"a": "href", "img": "src"}


class Document(HTMLParser):
    """Collect rendered link destinations, headings and explicit anchors."""

    def __init__(self) -> None:
        super().__init__()
        self.links: list[str] = []
        self.anchors: set[str] = set()
        self.heading_ids: set[str] = set()
        self.heading: list[str] | None = None

    def handle_starttag(self, tag, attrs) -> None:
        attributes = dict(attrs)
        if tag in HEADINGS:
            self.heading = []
        for attribute in ("id", "name") if tag == "a" else ("id",):
            if anchor := attributes.get(attribute):
                self.anchors.add(anchor)
        if attribute := LINK_ATTRIBUTES.get(tag):
            if target := attributes.get(attribute):
                self.links.append(target)

    def handle_data(self, data: str) -> None:
        if self.heading is not None:
            self.heading.append(data)

    def handle_endtag(self, tag: str) -> None:
        if tag not in HEADINGS or self.heading is None:
            return
        text = "".join(self.heading).strip().lower()
        self.heading = None
        base = "".join(
            character
            for character in text
            if character in " -_" or character.isalnum()
            or unicodedata.category(character).startswith("M")
        ).replace(" ", "-")
        anchor = base
        suffix = 1
        while anchor in self.heading_ids:
            anchor = f"{base}-{suffix}"
            suffix += 1
        self.heading_ids.add(anchor)
        self.anchors.add(anchor)


def main() -> int:
    root = Path(__file__).resolve().parents[1]
    listing = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
        cwd=root,
    )
    files = {path for path in os.fsdecode(listing).split("\0") if path and (root / path).is_file()}
    directories = {str(parent) for path in files for parent in PurePosixPath(path).parents}
    markdown = MarkdownIt("commonmark", {"html": True}).enable(["table", "strikethrough"])

    @cache
    def document(path: str) -> Document:
        page = Document()
        page.feed(markdown.render((root / path).read_text(encoding="utf-8-sig")))
        page.close()
        return page

    sources = sorted(
        path for path in files
        if path.lower().endswith(".md")
        and (not path.startswith("vendor/") or path == "vendor/README.md")
    )
    failures = 0
    checked = 0
    for path in sources:
        for link in document(path).links:
            try:
                url = urlsplit(link)
            except ValueError as error:
                print(f"{path}: {link!r}: {error}", file=sys.stderr)
                failures += 1
                continue
            if url.scheme or url.netloc:
                continue
            checked += 1
            href = unquote(url.path)
            dest = path
            if href.startswith("/"):
                dest = posixpath.normpath(href.lstrip("/"))
            elif href:
                dest = posixpath.normpath(posixpath.join(posixpath.dirname(path), href))
            anchor = unquote(url.fragment)
            issue = None
            if dest not in directories and (dest not in files or href.endswith("/")):
                issue = f"missing path {dest!r}"
            elif (
                anchor and dest in files and dest.lower().endswith(".md")
                and anchor not in document(dest).anchors
            ):
                issue = f"missing anchor {anchor!r} in {dest!r}"
            if issue:
                print(f"{path}: {link!r}: {issue}", file=sys.stderr)
                failures += 1
    print(f"Checked {checked} local links in {len(sources)} Markdown files. {failures} errors.")
    return int(failures != 0)


if __name__ == "__main__":
    sys.exit(main())
