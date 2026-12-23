"""Turns docs/getting-started.md into site/guide.html, so that there is only one guide to edit."""

import html
import pathlib
import re

root = pathlib.Path(__file__).resolve().parent.parent
page = (root / "site/index.html").read_text()
header = page[page.index("<header>") : page.index("</header>") + len("</header>")]


def inline(text):
    text = html.escape(text, quote=False)
    text = re.sub(r"`([^`]+)`", r"<code>\1</code>", text)
    text = re.sub(r"\*\*([^*]+)\*\*", r"<strong>\1</strong>", text)
    text = re.sub(r"\bCmd Shift (\w+)", r"<kbd>⇧⌘\1</kbd>", text)
    return re.sub(r"\bCmd (\w+|\S)", r"<kbd>⌘\1</kbd>", text)


def block(text):
    lines = text.split("\n")
    if text.startswith("```"):
        return "<pre>" + html.escape("\n".join(lines[1:-1])) + "</pre>"
    if heading := re.match(r"(#+) (.*)", text):
        level = len(heading[1])
        return f"<h{level}>{inline(heading[2])}</h{level}>"
    if text.startswith("| "):
        rows = [[inline(c.strip()) for c in line.strip("|").split("|")] for line in lines]
        cells = lambda row, tag: "<tr>" + "".join(f"<{tag}>{c}</{tag}>" for c in row) + "</tr>"
        return "<table>" + "\n".join([cells(rows[0], "th")] + [cells(r, "td") for r in rows[2:]]) + "</table>"
    if text.startswith("- "):
        return "<ul>" + "".join(f"<li>{inline(l[2:])}</li>" for l in lines) + "</ul>"
    if re.match(r"\d+\. ", text):
        return "<ol>" + "".join(f"<li>{inline(l.split('. ', 1)[1])}</li>" for l in lines) + "</ol>"
    return f"<p>{inline(' '.join(lines))}</p>"


guide = (root / "docs/getting-started.md").read_text().strip()
body = "\n".join(block(part) for part in re.split(r"\n\n+", guide))
(root / "site/guide.html").write_text(f"""<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Getting started with Mirage</title>
<link rel="icon" href="icon.svg">
<link rel="stylesheet" href="style.css">
<style>
main {{ max-width: 720px; padding: 32px 0 72px }}
h1 {{ font: 400 40px/1.2 "Geist Pixel", monospace; letter-spacing: 0; margin-bottom: 20px }}
h2 {{ font-size: 23px; margin: 52px 0 12px }}
p, li {{ color: var(--ink) }}
p, ol, ul, pre, table {{ margin: 0 0 16px }}
ol, ul {{ padding-left: 1.4em }} li {{ margin-bottom: 8px }}
code {{ font-size: .9em }} kbd {{ font: inherit; font-weight: 600 }}
table {{ border-collapse: collapse; width: 100% }}
th {{ text-align: left; font-weight: 400; color: var(--soft) }}
th, td {{ padding: 9px 24px 9px 0; border-bottom: 1px solid var(--line); vertical-align: top }}
</style>
{header}
<main>
{body}
<p>On Windows, press Ctrl instead of ⌘.</p>
</main>
</html>
""")
