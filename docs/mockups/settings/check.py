#!/usr/bin/env python3
"""Static checks for the settings mockups.

usage: python3 docs/mockups/settings/check.py [dir]

Per .html file: tag balance (SVG subtrees aside), duplicate ids, one pane per nav
item, one panel per tab, sheets wired to a trigger and a closer, every data-spy
resolving to an element id, every data-ic naming an icon in app.js, and every
class used defined in app.css.
"""

import re
import sys
from pathlib import Path

VOID = {
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta",
    "param", "source", "track", "wbr",
}
ALLOWED = {"light", "r", "y", "g", "sheeted", "dirty", "on", "wide", "mini"}

TAG = re.compile(r"<(/)?([a-zA-Z][\w-]*)((?:[^>\"']|\"[^\"]*\"|'[^']*')*)>", re.S)
ATTR = re.compile(r'\s([a-zA-Z-][\w:-]*)="([^"]*)"')


def strip(html: str) -> str:
    html = re.sub(r"<!--[\s\S]*?-->", "", html)
    html = re.sub(r"<svg[\s\S]*?</svg>", "<svg></svg>", html)
    html = re.sub(r"<script[\s\S]*?</script>", "", html)
    html = re.sub(r"<style[\s\S]*?</style>", "", html)
    return html


def attrs_of(text: str) -> dict[str, str]:
    return {key: value for key, value in ATTR.findall(text)}


def main() -> int:
    directory = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent
    css = (directory / "app.css").read_text(encoding="utf-8")
    defined = set(re.findall(r"\.(-?[_a-zA-Z][\w-]*)", css))
    icons = set(
        re.findall(
            r'^\s{2}"?([a-z][a-z0-9-]*)"?\s*:\s*[\'"`]<',
            (directory / "app.js").read_text(encoding="utf-8"),
            re.M,
        )
    )
    if len(icons) < 20:
        raise SystemExit(f"parsed only {len(icons)} icons out of app.js")
    failures = 0
    pages: dict[str, dict[str, set[str]]] = {}

    def fail(name: str, message: str) -> None:
        nonlocal failures
        failures += 1
        print(f"  x {name}: {message}")

    for path in sorted(directory.glob("*.html")):
        name = path.name
        html = path.read_text(encoding="utf-8")
        local_css = "\n".join(re.findall(r"<style[\s\S]*?</style>", html))
        local = set(re.findall(r"\.(-?[_a-zA-Z][\w-]*)", local_css))
        body = strip(html)
        print(name)

        stack: list[tuple[str, int]] = []
        for match in TAG.finditer(body):
            closing, tag, raw = match.group(1), match.group(2).lower(), match.group(3)
            if tag in VOID or raw.rstrip().endswith("/"):
                continue
            if closing:
                if not stack:
                    fail(name, f"</{tag}> with nothing open at {match.start()}")
                    continue
                open_tag, position = stack.pop()
                if open_tag != tag:
                    fail(name, f"</{tag}> closes <{open_tag}> opened at {position}")
            else:
                stack.append((tag, match.start()))
        if stack:
            fail(name, "unclosed: " + ", ".join(f"<{tag}>@{pos}" for tag, pos in stack))

        ids = re.findall(r'\sid="([^"]+)"', body)
        seen: set[str] = set()
        for item in ids:
            if item in seen:
                fail(name, f'duplicate id "{item}"')
            seen.add(item)

        panes = set(re.findall(r'data-pane="([^"]+)"', body))
        pane_ids = set(re.findall(r'data-pane-id="([^"]+)"', body))
        for pane in panes - pane_ids:
            fail(name, f'data-pane="{pane}" has no [data-pane-id]')
        for pane in pane_ids - panes:
            fail(name, f'[data-pane-id="{pane}"] has no nav item')

        tabs = set(re.findall(r'data-tab="([^"]+)"', body))
        panels = set(re.findall(r'data-tabpanel="([^"]+)"', body))
        for tab in tabs - panels:
            fail(name, f'data-tab="{tab}" has no [data-tabpanel]')
        for panel in panels - tabs:
            fail(name, f'[data-tabpanel="{panel}"] has no tab')

        sheets = set(re.findall(r'data-sheet="([^"]+)"', body))
        triggers = set(re.findall(r'data-sheet-open="([^"]+)"', body))
        for sheet in sheets - triggers:
            fail(name, f'sheet "{sheet}" has no trigger')
        if sheets and "data-sheet-close" not in body:
            fail(name, "sheet has no closer")

        for spy in set(re.findall(r'data-spy="([^"]+)"', body)):
            if spy not in seen:
                fail(name, f'data-spy="{spy}" has no element id')

        for ic in sorted(set(re.findall(r'data-ic="([^"]+)"', body)) - icons):
            fail(name, f'data-ic="{ic}" is not an icon in app.js')

        classes: set[str] = set()
        for value in re.findall(r'\sclass="([^"]*)"', body):
            classes.update(value.split())
        for item in classes:
            if item in defined or item in local or item in ALLOWED or item.startswith("is-"):
                continue
            fail(name, f'class ".{item}" is not in app.css or the page style block')

        pages[name] = {
            "ids": seen,
            "panes": panes,
            "pane_ids": pane_ids,
            "tabs": tabs,
            "panels": panels,
        }

        print(
            f"  {len(html.splitlines())} lines · {len(ids)} ids · {len(pane_ids)} panes · "
            f"{len(panels)} tab panels · {len(classes)} classes"
        )

    # links that cross pages, mostly the tour's rail: `page.html#screen` has to
    # name a screen that page actually has.
    print("links")
    for path in sorted(directory.glob("*.html")):
        body = strip(path.read_text(encoding="utf-8"))
        for href in set(re.findall(r'href="([^"]+)"', body)):
            file, _, fragment = href.partition("#")
            if not file.endswith(".html"):
                continue
            target = pages.get(file)
            if target is None:
                fail(path.name, f'href="{href}" names a page that is not here')
                continue
            if not fragment:
                continue
            for prefix, key in (("pane-", "pane_ids"), ("tab-", "panels")):
                if fragment.startswith(prefix):
                    screen = fragment[len(prefix):]
                    if screen not in target[key]:
                        fail(path.name, f'href="{href}" has no {prefix}{screen} in {file}')
                    break
            else:
                if fragment not in target["ids"]:
                    fail(path.name, f'href="{href}" has no id "{fragment}" in {file}')
    print(f"  {len(pages)} pages")

    if failures:
        print(f"\n{failures} problem(s)")
        return 1
    print("\nall checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
