#!/usr/bin/env python3
"""Build the static Pages artifact without external dependencies."""
import argparse
from html import escape
import json
import os
import re
import shutil
from pathlib import Path
from docs_build import index_docs, prepare_docs

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--out', required=True, type=Path)
parser.add_argument('--repository', default='', help='GitHub owner/repository for the source link')
args = parser.parse_args()
source = Path(__file__).resolve().parent
out = args.out.resolve()
if out == source or source.is_relative_to(out) or out.is_relative_to(source):
    parser.error('output must be outside the site source directory and its parents')
if args.repository and not re.fullmatch(r'[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+', args.repository):
    parser.error('repository must have the form owner/repository')
if out.exists() and any(out.iterdir()):
    parser.error('output directory must be empty; choose a fresh directory')
out.mkdir(parents=True, exist_ok=True)
for name in ('index.html', 'about.html', 'styles.css', 'site.js', 'lightbox.js', 'assets', 'examples', 'docs', 'docs.js',
             'de', 'for', 'compare', 'stories', 'languages', 'why'):
    item = source / name
    if not item.exists():
        continue
    if item.is_dir():
        shutil.copytree(item, out / name)
    else:
        shutil.copy2(item, out / name)
prepare_docs(out, source)
# Repository links and the release install commands appear only when the repository
# is known; otherwise they are removed and <!--norepo--> blocks (source build) stay.
keep, drop = ('repo', 'norepo') if args.repository else ('norepo', 'repo')
languages = json.loads((source / 'data/languages.json').read_text())
assert languages and len({row['name'] for row in languages}) == len(languages)
guide_count = len(list((source / 'docs').glob('*.html'))) - 1


def language_table(locale):
    headers = ('Language', 'Imports', 'Analysis and limits', 'Required tools') if locale == 'en' else (
        'Sprache', 'Imports', 'Analyse und Grenzen', 'Benötigte Werkzeuge')
    included = 'Included' if locale == 'en' else 'Enthalten'
    head = ''.join(f'<th scope="col">{label}</th>' for label in headers)
    rows = ''.join('<tr><th scope="row">' + escape(row['name']) + '</th><td>' + included +
                   '</td><td>' + escape(row[locale]['analysis']) + '</td><td>' +
                   escape(row[locale]['tools']) + '</td></tr>' for row in languages)
    return f'<div class="table-wrap"><table><thead><tr>{head}</tr></thead><tbody>{rows}</tbody></table></div>'


def language_setup(locale):
    title = 'Project setup details' if locale == 'en' else 'Details zur Projekteinrichtung'
    entries = ''.join(f'<li><strong>{escape(row["name"])}:</strong> '
                      f'{escape(row[locale]["setup"])}</li>' for row in languages if row[locale].get('setup'))
    protobuf = ('Protocol Buffers: service and message declarations in .proto files are read without protoc.'
                if locale == 'en' else
                'Protocol Buffers: Service- und Nachrichtendeklarationen in .proto-Dateien werden ohne protoc gelesen.')
    return f'<h3>{title}</h3><ul>{entries}</ul><p>{protobuf}</p>'


def render_header(out, page, locale, counterpart):
    de = locale == 'de'
    locale_root = out / 'de' if de else out
    home_file = locale_root / 'index.html'
    home_href = '#' if page == home_file else Path(os.path.relpath(home_file, page.parent)).as_posix()
    home_base = '' if page == home_file else home_href
    why_href = Path(os.path.relpath(locale_root / 'why/index.html', page.parent)).as_posix()
    compare_href = Path(os.path.relpath(locale_root / 'compare/index.html', page.parent)).as_posix()
    docs_href = Path(os.path.relpath(locale_root / 'docs/index.html', page.parent)).as_posix()
    other_locale = 'en' if de else 'de'
    other_target = counterpart if counterpart.is_file() else (out / 'index.html' if de else out / 'de/index.html')
    other_href = Path(os.path.relpath(other_target, page.parent)).as_posix()

    rel_parts = page.relative_to(locale_root).parts if page.is_relative_to(locale_root) else ()
    in_why = len(rel_parts) >= 1 and rel_parts[0] == 'why'
    in_docs = len(rel_parts) >= 1 and rel_parts[0] == 'docs'
    in_compare = len(rel_parts) >= 1 and rel_parts[0] == 'compare'
    in_examples = page.is_relative_to(locale_root / 'examples') or page.is_relative_to(locale_root / 'languages')

    nav_label = 'Hauptnavigation' if de else 'Main navigation'
    brand_label = 'Svelo Startseite' if de else 'Svelo home'
    why_label = 'Warum Svelo' if de else 'Why Svelo'
    examples_label = 'Beispiele' if de else 'Examples'
    compare_label = 'Vergleich' if de else 'Compare'
    docs_label = 'Doku' if de else 'Docs'
    cta_label = 'Installieren' if de else 'Install'

    why_cur = ' aria-current="page"' if in_why else ''
    examples_cur = ' aria-current="page"' if in_examples else ''
    compare_cur = ' aria-current="page"' if in_compare else ''
    docs_cur = ' aria-current="page"' if in_docs else ''

    return (
        f'<header class="header wrap">'
        f'<a class="brand" href="{home_href}" aria-label="{brand_label}"><span class="mark" aria-hidden="true"><svg viewBox="0 0 48 48" width="26" height="26"><path class="s-arm" d="M10 14L24 6L38 14V20L24 12L10 20Z"/><path class="s-arm" d="M38 34L24 42L10 34V28L24 36L38 28Z"/><path class="s-mid" d="M10 14L38 28V34L10 20Z"/></svg></span> Svelo</a>'
        f'<nav aria-label="{nav_label}">'
        f'<a href="{why_href}"{why_cur}>{why_label}</a>'
        f'<a href="{home_base}#explore">Tour</a>'
        f'<a href="{home_base}#examples"{examples_cur}>{examples_label}</a>'
        f'<a href="{compare_href}"{compare_cur}>{compare_label}</a>'
        f'<a class="nav-docs" href="{docs_href}"{docs_cur}>{docs_label}</a>'
        f'<a class="language-switch" href="{other_href}" lang="{other_locale}" hreflang="{other_locale}">{other_locale.upper()}</a>'
        f'<a class="repo-link" href="@@REPOSITORY_URL@@" hidden>GitHub <span aria-hidden="true">↗</span></a>'
        f'<a class="nav-cta" href="{home_base}#start">{cta_label} <span aria-hidden="true">↗</span></a>'
        f'</nav></header>'
    )


def render_footer(out, page, locale):
    # One footer per locale for every page keeps EN and DE in sync.
    de = locale == 'de'
    locale_root = out / 'de' if de else out
    rel = lambda target: Path(os.path.relpath(target, page.parent)).as_posix()
    home_file = locale_root / 'index.html'
    home_href = '#main' if page == home_file else rel(home_file)
    summary = ('Open-Source-Softwarearchitekturanalyse · MIT OR Apache-2.0 · Lokal, keine Telemetrie · '
               'Drittprojekte behalten ihre Lizenzen.' if de else
               'Open-source software architecture analysis · MIT OR Apache-2.0 · Local, zero telemetry · '
               'Third-party projects retain their own licenses.')
    why = 'Warum Svelo' if de else 'Why Svelo'
    languages_label = '12 Sprachen' if de else '12 Languages'
    about = 'Über die Beispiele' if de else 'About &amp; sources'
    compare = 'Vergleich' if de else 'Compare'
    top = 'Nach oben ↑' if de else 'Back to top ↑'
    evidence = 'Fehlende Evidenz ist keine Null.' if de else 'Missing evidence is not a zero.'
    return (
        f'<footer class="wrap footer">'
        f'<a class="brand" href="{home_href}"><span class="mark" aria-hidden="true"><svg viewBox="0 0 48 48" width="26" height="26"><path class="s-arm" d="M10 14L24 6L38 14V20L24 12L10 20Z"/><path class="s-arm" d="M38 34L24 42L10 34V28L24 36L38 28Z"/><path class="s-mid" d="M10 14L38 28V34L10 20Z"/></svg></span> Svelo</a>'
        f'<p>{summary}</p>'
        f'<a href="{rel(locale_root / "why/index.html")}">{why}</a>'
        f'<a href="{rel(locale_root / "languages/index.html")}">{languages_label}</a>'
        f'<a href="{rel(locale_root / "about.html")}">{about}</a>'
        f'<a href="{rel(locale_root / "compare/index.html")}">{compare}</a>'
        f'<a class="repo-link" href="@@REPOSITORY_URL@@" hidden>GitHub ↗</a>'
        f'<a class="maker-link" href="https://hartmann-software-engineering.de/" rel="noopener">Hartmann Software Engineering ↗</a>'
        f'<a href="#main">{top}</a>'
        f'<p class="evidence-motto">{evidence}</p>'
        f'</footer>'
    )


for page in out.rglob('*.html'):
    text = page.read_text()
    locale = 'de' if '<html lang="de"' in text else 'en'
    relative = page.relative_to(out)
    counterpart = out.joinpath(*relative.parts[1:]) if relative.parts[0] == 'de' else out / 'de' / relative
    if counterpart.is_file():
        other_locale = 'en' if locale == 'de' else 'de'
        other_url = Path(os.path.relpath(counterpart, page.parent)).as_posix()
        alternate = f'<link rel="alternate" hreflang="{other_locale}" href="{other_url}">'
        if not re.search(r'<link\b[^>]*hreflang="' + other_locale + '"', text):
            text = text.replace('</head>', alternate + '</head>')
    if re.search(r'<header\b[^>]*class="header\b.*?</header>', text, flags=re.S):
        text = re.sub(
            r'<header\b[^>]*class="header\b.*?</header>',
            lambda _: render_header(out, page, locale, counterpart),
            text,
            count=1,
            flags=re.S,
        )
    text = re.sub(r'<footer\b.*?</footer>', lambda _: render_footer(out, page, locale), text, count=1, flags=re.S)
    text = text.replace('@@LANGUAGE_COUNT@@', str(len(languages)))
    table = language_table(locale)
    if page.name == 'prerequisites.html':
        table += language_setup(locale)
    text = text.replace('@@LANGUAGE_TABLE@@', table)
    text = text.replace('@@GUIDE_COUNT@@', str(guide_count))
    text = re.sub(rf'<!--{drop}-->.*?<!--/{drop}-->', '', text, flags=re.S)
    text = re.sub(rf'<!--/?{keep}-->', '', text)
    if args.repository:
        text = text.replace('href="@@REPOSITORY_URL@@" hidden', 'href="https://github.com/' + args.repository + '"')
        text = text.replace('@@REPOSITORY@@', args.repository)
    else:
        text = re.sub(r'<a class="[^"]*repo-link[^"]*" href="@@REPOSITORY_URL@@" hidden>.*?</a>', '', text)
    maker = '<a class="maker-link" href="https://hartmann-software-engineering.de/" rel="noopener">Hartmann Software Engineering ↗</a>'
    if 'class="maker-link"' not in text:
        text = re.sub(r'((?:<a href="#main">[^<]*</a>\s*)?</footer>)', lambda m: maker + m.group(1), text, count=1)
    evidence = 'Fehlende Evidenz ist keine Null.' if locale == 'de' else 'Missing evidence is not a zero.'
    if evidence not in text:
        text = text.replace('</footer>', f'<p class="evidence-motto">{evidence}</p></footer>')
    overlay_url = Path(os.path.relpath(out / 'lightbox.js', page.parent)).as_posix()
    text = text.replace('</body>', f'<script src="{overlay_url}" defer></script></body>')
    page.write_text(text)
index_docs(out)
(out / '.nojekyll').touch()
print(f'Built static site: {out}')
