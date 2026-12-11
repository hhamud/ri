#!/usr/bin/env python3
"""Static checks for the settings mockups.

usage: python3 docs/mockups/settings/check.py [dir]

Per .html file: tag balance (SVG subtrees aside), duplicate ids, one pane per nav
item, one panel per tab, sheets wired to a trigger and a closer, every data-spy
resolving to an element id, every data-ic naming an icon in app.js, and every
class used defined in app.css.

Across app.css: every font size and radius comes from the declared scale, and every
foreground/background token pair clears its contrast floor in both themes.
"""

import re
import sys
from pathlib import Path

TYPE_SCALE = {10, 11, 12, 13, 15, 20, 22}
RADII = {"4px", "8px", "999px", "50%"}

# (foreground, background, floor). Body text needs 4.5, decorative and micro
# labels 3.0, and anything carrying meaning on a tint 4.0.
CONTRAST = [
    ("fg", "bg", 4.5),
    ("fg", "card", 4.5),
    ("muted-fg", "bg", 4.5),
    ("muted-fg", "card", 4.5),
    ("muted-fg", "sidebar", 4.5),
    ("faint", "bg", 3.0),
    ("faint", "card", 3.0),
    ("page-fg", "page-bg", 4.5),
    ("page-muted", "page-bg", 4.5),
    ("brand-fg", "brand", 4.5),
    ("destructive", "danger-bg", 4.5),
    ("success", "card", 4.0),
    # ri's warning token is #b4832e in light: 3.37:1 on the card, an accent for
    # badges and bars rather than body text. Darkening it here would stop the
    # mockup matching the app, so it is held to the non-text floor instead.
    ("warning", "card", 3.0),
    ("destructive", "card", 4.0),
    ("brand", "card", 4.0),
]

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


def luminance(value: str) -> float:
    channels = []
    for i in (1, 3, 5):
        c = int(value[i:i + 2], 16) / 255
        channels.append(c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4)
    r, g, b = channels
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast_ratio(a: str, b: str) -> float:
    la, lb = luminance(a), luminance(b)
    hi, lo = max(la, lb), min(la, lb)
    return (hi + 0.05) / (lo + 0.05)


def theme_tokens(css: str, selector: str) -> dict[str, str]:
    block = re.search(re.escape(selector) + r"\s*\{([^}]*)\}", css)
    if not block:
        return {}
    return dict(re.findall(r"--([\w-]+):\s*(#[0-9a-fA-F]{6})", block.group(1)))


def audit_scale(css: str, fail, name: str = "app.css") -> None:
    sizes = {float(v) for v in re.findall(r"font-size:\s*([\d.]+)px", css)}
    for size in sorted(sizes - TYPE_SCALE):
        fail(name, f"font-size {size:g}px is off the type scale {sorted(TYPE_SCALE)}")

    for raw in set(re.findall(r"border-radius:\s*([^;]+);", css)):
        value = raw.strip()
        if value.startswith("var("):
            continue
        for part in (p.strip() for p in value.split("/")[0].split()):
            if part in {"0", "none"} or part in RADII:
                continue
            fail(name, f"border-radius {part} is off the radius scale {sorted(RADII)}")


def audit_contrast(css: str, fail) -> None:
    themes = {
        "light": theme_tokens(css, ":root"),
        "nord": theme_tokens(css, '[data-theme="nord"]'),
    }
    for name, tokens in themes.items():
        if not tokens:
            fail("app.css", f"could not read the {name} theme tokens")
            continue
        for fg, bg, floor in CONTRAST:
            if fg not in tokens or bg not in tokens:
                fail("app.css", f"{name}: missing --{fg} or --{bg}")
                continue
            ratio = contrast_ratio(tokens[fg], tokens[bg])
            if ratio + 1e-9 < floor:
                fail(
                    "app.css",
                    f"{name}: --{fg} on --{bg} is {ratio:.2f}:1, below {floor}:1",
                )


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
        audit_scale(local_css, fail, name)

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

    print("kit")
    audit_scale(css, fail)
    audit_contrast(css, fail)
    sizes = len(set(re.findall(r"font-size:\s*([\d.]+)px", css)))
    print(f"  {sizes} type sizes · {len(CONTRAST) * 2} contrast pairs checked")

    if failures:
        print(f"\n{failures} problem(s)")
        return 1
    print("\nall checks passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
