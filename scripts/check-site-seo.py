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
HTTPS_AUTHORITIES = {HOST, f"{HOST}:443"}
PROXIED_SCRIPTS = {"/u/script.js"}
IMAGE_ATTRIBUTES = {
    "image": {"href", "xlink:href"},
    "img": {"src", "srcset"},
    "source": {"srcset"},
    "video": {"poster"},
}
SITEMAP_NS = "{http://www.sitemaps.org/schemas/sitemap/0.9}"
SOCIAL_TAGS = (
    "og:type", "og:site_name", "og:title", "og:description", "og:url",
    "og:image", "og:image:width", "og:image:height", "og:image:alt",
    "twitter:card", "twitter:title", "twitter:description", "twitter:image",
    "twitter:image:alt",
)
CSS_URL = re.compile(r"""url\(\s*(?:"([^"]*)"|'([^']*)'|([^\s)]+))\s*\)""", re.I)
CSS_IMPORT = re.compile(r"""@import\s+["']([^"']+)["']""", re.I)
MARKDOWN_LINK = re.compile(r"""\[[^\]]+\]\(\s*<?([^)\s>]+)>?(?:\s+["'][^"']*["'])?\s*\)""")


def srcset_urls(value):
    # Split off descriptors after the URL so commas inside a data URL stay intact.
    while value := value.lstrip(", \t\n\f\r"):
        url = re.match(r"[^ \t\n\f\r]+", value)[0]
        yield url.rstrip(",")
        value = value[len(url):]
        if not url.endswith(","):
            _, _, value = value.partition(",")


class Page(HTMLParser):
    def __init__(self, source):
        super().__init__()
        self.in_head = False
        self.title = []
        self.in_title = False
        self.meta = {}
        self.refresh = []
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
            if attrs.get("http-equiv", "").lower() == "refresh":
                self.refresh.append(attrs.get("content", "").strip())
            key = attrs.get("property") or attrs.get("name")
            if key in (*SOCIAL_TAGS, "description", "robots"):
                if key in self.meta:
                    self.errors.append(f"duplicate meta tag {key}")
                self.meta[key] = attrs.get("content", "").strip()

        rel = set(attrs.get("rel", "").lower().split())
        if tag == "link" and "canonical" in rel:
            if not self.in_head:
                self.errors.append("canonical link must be in the head")
            self.canonical.append(attrs.get("href"))
        if "id" in attrs:
            self.anchors.add(attrs["id"])
        if tag == "a" and "name" in attrs:
            self.anchors.add(attrs["name"])

        image_attributes = IMAGE_ATTRIBUTES.get(tag, set())
        if tag == "link" and "stylesheet" not in rel:
            if "preload" in rel and attrs.get("as", "").lower() == "image":
                image_attributes = {"href", "imagesrcset"}
            elif rel & {"icon", "apple-touch-icon", "apple-touch-icon-precomposed"}:
                image_attributes = {"href"}
        elif tag == "input" and attrs.get("type", "").lower() == "image":
            image_attributes = {"src"}

        line, _ = self.getpos()
        for name, value in attrs.items():
            if name.startswith("on"):
                self.errors.append(f"line {line}: inline event attribute {name}")
            if name in {"href", "xlink:href", "src", "poster", "action", "formaction"} or (
                name == "data" and tag == "object"
            ):
                if tag == "script" and name == "src":
                    kind = "script"
                elif name in image_attributes:
                    kind = "image"
                else:
                    asset = name in {"src", "poster", "data"} or tag in {"link", "image", "use"}
                    kind = "asset" if asset else "link"
                self.references.append((line, value, kind))
            if name in {"srcset", "imagesrcset"}:
                kind = "image" if name in image_attributes else "asset"
                for url in srcset_urls(value):
                    self.references.append((line, url, kind))

        if tag == "script":
            self.script = ("src" in attrs, attrs.get("type", "").lower(), [])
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
    return errors, listed


def check_llms(path, sitemap_urls, pages, stylesheets):
    if not path.is_file():
        return [f"{path.name}: missing file"]
    text = path.read_text(encoding="utf-8")
    if not text.strip():
        return [f"{path.name}: file is empty"]
    errors = []
    linked = set()
    for line_no, line in enumerate(text.splitlines(), start=1):
        for match in MARKDOWN_LINK.finditer(line):
            value = match.group(1)
            linked.add(value)
            error = check_reference(value, "link", f"{ORIGIN}/", pages, stylesheets)
            if error:
                errors.append(f"{path.name}:{line_no}: {error}")
    guide_urls = {url for url in sitemap_urls if urlsplit(url).path.startswith("/guides/")}
    errors.extend(f"{path.name}: missing guide URL {url}" for url in sorted(guide_urls - linked))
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
    guides_hub = path == SITE / "guides/index.html"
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
    if page.meta.get("og:type") != ("website" if (main or guides_hub) else "article"):
        page.errors.append("incorrect og:type")
    if page.meta.get("twitter:card") != "summary_large_image":
        page.errors.append("expected a summary_large_image Twitter card")
    for name in ("og:image", "twitter:image"):
        if page.meta.get(name):
            page.references.append((name, page.meta[name], "social image"))

    types = set()
    for block in page.json_ld:
        try:
            types.update(schema_types(block))
        except ValueError as error:
            page.errors.append(f"invalid JSON-LD: {error}")
    if main:
        required = {"WebSite", "SoftwareApplication", "VideoObject", "FAQPage"}
    elif guides_hub:
        required = {"CollectionPage", "ItemList", "BreadcrumbList"}
    else:
        required = {"Article", "BreadcrumbList"}
    if required - types:
        page.errors.append(f"missing JSON-LD types: {', '.join(sorted(required - types))}")


def check_noindex_page(path, page):
    directives = {part.strip().lower() for part in page.meta.get("robots", "").split(",")}
    if "noindex" not in directives:
        page.errors.append("must include a noindex robots meta tag")
    if path == SITE / "privacy/index.html":
        if page.refresh != ["0; url=/#privacy"]:
            page.errors.append("expected one immediate meta refresh to /#privacy")
        if page.canonical != [f"{ORIGIN}/#privacy"]:
            page.errors.append(f"expected one canonical link to {ORIGIN}/#privacy")
        if page.json_ld:
            page.errors.append("privacy redirect must not contain inline scripts")


def check_reference(value, kind, base, pages, stylesheets):
    if not value.strip():
        return "empty link or asset URL"
    try:
        url = urlsplit(value if kind == "social image" else urljoin(base, value))
    except ValueError as error:
        return f"invalid URL {value!r}: {error}"

    same_origin = url.scheme == "https" and url.netloc.lower() in HTTPS_AUTHORITIES
    if kind == "social image" and not same_origin:
        return f"expected an absolute HTTPS URL at {ORIGIN}: {value!r}"
    if url.scheme == "javascript":
        return f"executable URL {value!r}"
    if url.scheme == "data":
        if kind == "image" and url.path.lower().startswith("image/") and "," in url.path:
            return None
        return f"data URL requires an image attribute and an image MIME type: {value!r}"
    if not same_origin:
        if url.hostname == HOST:
            return f"expected a URL at {ORIGIN}: {value!r}"
        return f"external asset {value!r}" if kind != "link" else None

    if kind == "script" and url.path in PROXIED_SCRIPTS and not url.fragment:
        return None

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
    guides_hub = SITE / "guides/index.html"
    paths = [
        SITE / "index.html",
        *([guides_hub] if guides_hub.is_file() else []),
        *sorted((SITE / "guides").glob("*/index.html")),
    ]
    errors, sitemap_urls = check_crawl(paths)
    noindex = [SITE / "privacy/index.html"]
    not_found = SITE / "404.html"
    if not_found.is_file():
        noindex.append(not_found)
    pages = {path: Page(path.read_text(encoding="utf-8")) for path in paths + noindex}
    titles = set()
    stylesheets = set()
    errors.extend(check_llms(SITE / "llms.txt", sitemap_urls, pages, stylesheets))
    for path, page in pages.items():
        if path in noindex:
            check_noindex_page(path, page)
        else:
            check_page(path, page, titles)
        base = f"{ORIGIN}/404.html" if path == not_found else canonical_url(path)
        for line, value, kind in page.references:
            error = check_reference(value, kind, base, pages, stylesheets)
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
            error = check_reference(value, "asset", f"{ORIGIN}/{relative}", pages, stylesheets)
            if error:
                errors.append(f"{relative}: {error}")

    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked robots.txt, sitemap.xml, llms.txt, {len(pages)} HTML pages, and {len(checked_css)} stylesheets.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, ElementTree.ParseError) as error:
        sys.exit(f"Site check failed: {error}")
