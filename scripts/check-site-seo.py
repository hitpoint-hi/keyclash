#!/usr/bin/env python3
"""Check the published HTML, crawl metadata, and local assets without network access."""

from datetime import date
from html.parser import HTMLParser
import json
from pathlib import Path
import posixpath
import re
import sys
from urllib.parse import unquote, urljoin, urlsplit
from xml.etree import ElementTree

SITE = Path(__file__).resolve().parents[1] / "site"
ORIGIN = "https://keyclash.app"
HOST = urlsplit(ORIGIN).hostname
SITEMAP_NS = "{http://www.sitemaps.org/schemas/sitemap/0.9}"
SOCIAL_TAGS = (
    "og:type", "og:site_name", "og:title", "og:description", "og:url",
    "og:image", "og:image:width", "og:image:height", "og:image:alt",
    "twitter:card", "twitter:title", "twitter:description", "twitter:image",
    "twitter:image:alt",
)
CSS_URL = re.compile(r"""url\(\s*(?:"([^"]*)"|'([^']*)'|([^\s)]+))\s*\)""", re.I)
CSS_IMPORT = re.compile(r"""@import\s+["']([^"']+)["']""", re.I)


class Page(HTMLParser):
    def __init__(self, source):
        super().__init__()
        self.in_head = False
        self.title = []
        self.in_title = False
        self.meta = {}
        self.canonical = []
        self.anchors = set()
        self.references = []
        self.json_ld = []
        self.script = None
        self.errors = []
        self.feed(source)
        self.close()
        if self.script is not None:
            self.errors.append("unclosed <script>")

    def handle_starttag(self, tag, attrs):
        attrs = {name: value or "" for name, value in attrs}
        if tag == "head":
            self.in_head = True
        if tag == "title" and self.in_head:
            self.title.append("")
            self.in_title = True
        if tag == "meta" and self.in_head:
            key = attrs.get("property") or attrs.get("name")
            if key in (*SOCIAL_TAGS, "description"):
                if key in self.meta:
                    self.errors.append(f"duplicate meta tag {key}")
                self.meta[key] = attrs.get("content", "").strip()

        if tag == "link" and "canonical" in attrs.get("rel", "").lower().split():
            if not self.in_head:
                self.errors.append("canonical link must be in the head")
            self.canonical.append(attrs.get("href"))
        if "id" in attrs:
            self.anchors.add(attrs["id"])
        if tag == "a" and "name" in attrs:
            self.anchors.add(attrs["name"])

        line, _ = self.getpos()
        for name, value in attrs.items():
            if name.startswith("on"):
                self.errors.append(f"line {line}: inline event attribute {name}")
            if name in {"href", "xlink:href", "src", "poster", "action", "formaction"} or (
                name == "data" and tag == "object"
            ):
                asset = name in {"src", "poster", "data"} or tag in {"link", "image", "use"}
                self.references.append((line, value, asset))
            if name in {"srcset", "imagesrcset"}:
                for candidate in value.split(","):
                    fields = candidate.split()
                    if fields:
                        self.references.append((line, fields[0], True))

        if tag == "script":
            self.script = ("src" in attrs, attrs.get("type", "").lower(), [])
            if attrs.get("src", "").strip().lower().startswith("data:"):
                self.errors.append(f"line {line}: embedded script URL")
            if "src" not in attrs and self.script[1] != "application/ld+json":
                self.errors.append(f"line {line}: inline executable or unsupported script")

    def handle_endtag(self, tag):
        if tag == "head":
            self.in_head = False
        if tag == "title":
            self.in_title = False
        if tag == "script" and self.script is not None:
            external, script_type, parts = self.script
            code = "".join(parts)
            if external and (code.strip() or script_type == "application/ld+json"):
                self.errors.append("external script contains inline content or uses the JSON-LD type")
            if not external and script_type == "application/ld+json":
                self.json_ld.append(code)
            self.script = None

    def handle_data(self, data):
        if self.in_title:
            self.title[-1] += data
        if self.script is not None:
            self.script[2].append(data)


def canonical_url(path):
    directory = path.parent.relative_to(SITE).as_posix()
    return ORIGIN + ("/" if directory == "." else f"/{directory}/")


def local_file(url_path):
    decoded = unquote(url_path) or "/"
    if decoded.endswith("/"):
        decoded += "index.html"
    path = (SITE / posixpath.normpath(decoded).lstrip("/")).resolve()
    return path if path.is_relative_to(SITE) and path.is_file() else None


def check_crawl(pages):
    errors = []
    sitemap_url = f"{ORIGIN}/sitemap.xml"
    robots = [line.strip() for line in (SITE / "robots.txt").read_text(encoding="utf-8").splitlines() if line.strip()]
    if robots != ["User-agent: *", "Allow: /", f"Sitemap: {sitemap_url}"]:
        errors.append("robots.txt: expected a wildcard allow group and the canonical sitemap URL")

    root = ElementTree.parse(SITE / "sitemap.xml").getroot()
    if root.tag != f"{SITEMAP_NS}urlset":
        errors.append("sitemap.xml: expected a sitemap urlset")
    listed = set()
    for entry in root.findall(f"{SITEMAP_NS}url"):
        locations = entry.findall(f"{SITEMAP_NS}loc")
        if len(locations) != 1 or not locations[0].text:
            errors.append("sitemap.xml: each entry needs one non-empty loc")
            continue
        location = locations[0].text.strip()
        url = urlsplit(location)
        if location in listed:
            errors.append(f"sitemap.xml: duplicate URL {location}")
        listed.add(location)
        if url.scheme != "https" or url.netloc != HOST or url.query or url.fragment or not local_file(url.path):
            errors.append(f"sitemap.xml: {location!r} does not identify a local file at {ORIGIN}")
        lastmod = entry.findtext(f"{SITEMAP_NS}lastmod", "")
        try:
            if date.fromisoformat(lastmod).isoformat() != lastmod:
                raise ValueError(lastmod)
        except ValueError:
            errors.append(f"sitemap.xml: {location!r} needs a YYYY-MM-DD lastmod")

    expected = {canonical_url(path) for path in pages}
    errors.extend(f"sitemap.xml: missing {url}" for url in sorted(expected - listed))
    errors.extend(f"sitemap.xml: unexpected {url}" for url in sorted(listed - expected))
    return errors


def reject_constant(value):
    raise ValueError(f"{value} is not a JSON value")


def schema_types(block):
    data = json.loads(block, parse_constant=reject_constant)
    if not isinstance(data, dict) or data.get("@context") != "https://schema.org":
        raise ValueError("expected an object with the Schema.org @context")
    nodes = data.get("@graph", [data])
    if not isinstance(nodes, list) or not nodes:
        raise ValueError("expected a non-empty @graph")
    types = set()
    for node in nodes:
        kind = node.get("@type") if isinstance(node, dict) else None
        values = kind if isinstance(kind, list) else [kind]
        if not values or not all(isinstance(value, str) and value.strip() for value in values):
            raise ValueError("each JSON-LD node needs a non-empty @type")
        types.update(values)
    return types


def check_page(path, page, titles):
    expected = canonical_url(path)
    main = path == SITE / "index.html"
    titles_found = [" ".join(title.split()) for title in page.title]
    if len(titles_found) != 1 or not 0 < len(titles_found[0]) <= 70:
        page.errors.append("expected one title of 1–70 characters")
    else:
        title = titles_found[0]
        if title.casefold() in titles:
            page.errors.append(f"duplicate title {title!r}")
        titles.add(title.casefold())
    if not 0 < len(page.meta.get("description", "")) <= 165:
        page.errors.append("expected one meta description of 1–165 characters")
    if page.canonical != [expected]:
        page.errors.append(f"expected one canonical link to {expected}")
    for key in SOCIAL_TAGS:
        if not page.meta.get(key):
            page.errors.append(f"missing social tag {key}")
    if page.meta.get("og:url") != expected:
        page.errors.append("og:url must match the canonical URL")
    if page.meta.get("og:type") != ("website" if main else "article"):
        page.errors.append("incorrect og:type")
    if page.meta.get("twitter:card") != "summary_large_image":
        page.errors.append("expected a summary_large_image Twitter card")
    for name in ("og:image", "twitter:image"):
        if page.meta.get(name):
            page.references.append(("metadata", page.meta[name], True))

    types = set()
    for block in page.json_ld:
        try:
            types.update(schema_types(block))
        except ValueError as error:
            page.errors.append(f"invalid JSON-LD: {error}")
    required = {"SoftwareApplication", "FAQPage"} if main else {"Article", "BreadcrumbList"}
    if required - types:
        page.errors.append(f"missing JSON-LD types: {', '.join(sorted(required - types))}")


def check_reference(value, asset, base, pages, stylesheets):
    if not value.strip():
        return "empty link or asset URL"
    try:
        url = urlsplit(urljoin(base, value))
    except ValueError as error:
        return f"invalid URL {value!r}: {error}"

    if url.scheme == "javascript":
        return f"executable URL {value!r}"
    if asset and url.scheme == "data":
        return None
    if (url.scheme not in {"http", "https"} or url.hostname != HOST):
        return f"external asset {value!r}" if asset else None

    target = local_file(url.path)
    if target is None:
        return f"missing local link or asset {value!r}"
    if target.suffix == ".css":
        stylesheets.add(target)
    if url.fragment and target.suffix == ".html":
        if target not in pages:
            return f"cannot check fragment in {value!r}"
        if unquote(url.fragment) not in pages[target].anchors:
            return f"missing fragment {value!r}"
    return None


def main():
    paths = [SITE / "index.html", *sorted((SITE / "guides").glob("*/index.html"))]
    errors = check_crawl(paths)
    pages = {path: Page(path.read_text(encoding="utf-8")) for path in paths}
    titles = set()
    stylesheets = set()
    for path, page in pages.items():
        check_page(path, page, titles)
        for line, value, asset in page.references:
            error = check_reference(value, asset, canonical_url(path), pages, stylesheets)
            if error:
                page.errors.append(f"{line}: {error}")
        errors.extend(f"{path.relative_to(SITE)}: {error}" for error in page.errors)

    checked_css = set()
    while stylesheets - checked_css:
        path = min(stylesheets - checked_css)
        checked_css.add(path)
        relative = path.relative_to(SITE).as_posix()
        css = re.sub(r"/\*.*?\*/", "", path.read_text(encoding="utf-8"), flags=re.S)
        urls = [next(value for value in match.groups() if value is not None) for match in CSS_URL.finditer(css)]
        for value in (*urls, *CSS_IMPORT.findall(css)):
            error = check_reference(value, True, f"{ORIGIN}/{relative}", pages, stylesheets)
            if error:
                errors.append(f"{relative}: {error}")

    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked robots.txt, sitemap.xml, {len(pages)} HTML pages, and {len(checked_css)} stylesheets.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, ElementTree.ParseError) as error:
        sys.exit(f"Site check failed: {error}")
