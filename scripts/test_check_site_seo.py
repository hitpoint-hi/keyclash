"""Regression tests for the static site checker."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest


SPEC = importlib.util.spec_from_file_location(
    "check_site_seo", Path(__file__).with_name("check-site-seo.py")
)
seo = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(seo)

IMAGE = "data:image/png;base64,AAAA"


class SiteSeoTests(unittest.TestCase):
    def reference_errors(self, page):
        return [
            error
            for _, value, kind in page.references
            if (error := seo.check_reference(value, kind, f"{seo.ORIGIN}/", {}, set()))
        ]

    def test_repository_site_passes(self):
        errors = StringIO()
        with redirect_stderr(errors), redirect_stdout(StringIO()):
            status = seo.main()
        self.assertEqual(status, 0, errors.getvalue())

    def test_privacy_redirect_and_homepage_footer(self):
        home = (seo.SITE / "index.html").read_text(encoding="utf-8")
        footer = home.split('<footer class="wrap">', 1)[1].split("</footer>", 1)[0]
        self.assertRegex(footer, r'<a href="#privacy">Privacy</a\s*>')
        self.assertIn("privacy", seo.Page(home).anchors)

        path = seo.SITE / "privacy/index.html"
        source = path.read_text(encoding="utf-8")
        self.assertIn('<a class="button" href="/#privacy">Go to Keyclash privacy details</a>', source)
        page = seo.Page(source)
        seo.check_noindex_page(path, page)
        self.assertEqual(page.errors, [])

    def test_privacy_requires_one_immediate_refresh_to_homepage_privacy(self):
        for content in ("", "5; url=/#privacy", "0; url=/privacy/", "0; url=/#guides"):
            with self.subTest(content=content):
                page = seo.Page(
                    '<head><meta name="robots" content="noindex">'
                    '<link rel="canonical" href="https://keyclash.app/#privacy">'
                    f'<meta http-equiv="refresh" content="{content}"></head>'
                )
                seo.check_noindex_page(seo.SITE / "privacy/index.html", page)
                self.assertEqual(page.errors, ["expected one immediate meta refresh to /#privacy"])

    def test_social_images_require_absolute_https_on_the_site_origin(self):
        for tag in ("og:image", "twitter:image"):
            for url in (
                "/share.jpg",
                "share.jpg",
                "//keyclash.app/share.jpg",
                "http://keyclash.app/share.jpg",
                "https://keyclash.app:8443/share.jpg",
                "https://keyclash.app.example.com/share.jpg",
                IMAGE,
            ):
                with self.subTest(tag=tag, url=url):
                    page = seo.Page(f'<head><meta name="{tag}" content="{url}"></head>')
                    seo.check_page(seo.SITE / "index.html", page, set())
                    self.assertEqual(
                        self.reference_errors(page),
                        [f"expected an absolute HTTPS URL at {seo.ORIGIN}: {url!r}"],
                    )

    def test_secure_social_image_must_exist(self):
        page = seo.Page('<head><meta name="twitter:image" content="https://keyclash.app/absent.jpg"></head>')
        seo.check_page(seo.SITE / "index.html", page, set())
        self.assertEqual(
            self.reference_errors(page),
            ["missing local link or asset 'https://keyclash.app/absent.jpg'"],
        )

    def test_internal_absolute_references_require_the_site_origin(self):
        for source in (
            '<a href="http://keyclash.app/">Home</a>',
            '<script src="http://keyclash.app/keymap.js"></script>',
            '<link rel="stylesheet" href="https://keyclash.app:8443/homepage.css">',
        ):
            with self.subTest(source=source):
                self.assertTrue(self.reference_errors(seo.Page(source)))

    def test_embedded_images_work_in_image_attributes(self):
        for source in (
            f'<img src="{IMAGE}">',
            f'<img srcset="{IMAGE}">',
            f'<picture><source srcset="{IMAGE} 1x, /share.jpg 2x"></picture>',
            f'<video poster="{IMAGE}"></video>',
            f'<link rel="preload" as="image" imagesrcset="{IMAGE} 1x, /share.jpg 2x">',
        ):
            with self.subTest(source=source):
                self.assertEqual(self.reference_errors(seo.Page(source)), [])

    def test_srcset_still_checks_candidates_after_an_embedded_image(self):
        page = seo.Page(f'<img srcset="{IMAGE} 1x, https://example.com/share.jpg 2x">')
        self.assertEqual(
            self.reference_errors(page),
            ["external asset 'https://example.com/share.jpg'"],
        )

    def test_data_urls_are_rejected_outside_image_attributes(self):
        for source in (
            '<a href="data:text/plain,fixture">Download</a>',
            f'<script src="{IMAGE}"></script>',
            f'<link rel="stylesheet" href="{IMAGE}">',
            f'<link rel="stylesheet icon" href="{IMAGE}">',
            f'<link rel="preload" as="font" href="{IMAGE}">',
            f'<iframe src="{IMAGE}"></iframe>',
            f'<object data="{IMAGE}"></object>',
            f'<video src="{IMAGE}"></video>',
            '<img src="data:text/plain,fixture">',
        ):
            with self.subTest(source=source):
                self.assertTrue(self.reference_errors(seo.Page(source)))

    def test_schema_types_accepts_a_string_and_a_list(self):
        block = json.dumps({
            "@context": "https://schema.org",
            "@graph": [
                {"@type": ["SoftwareApplication", "SoftwareSourceCode"]},
                {"@type": "FAQPage"},
            ],
        })
        self.assertEqual(seo.schema_types(block), {"SoftwareApplication", "SoftwareSourceCode", "FAQPage"})

    def test_schema_types_rejects_invalid_types(self):
        for kind in ("", [], 1, ["SoftwareApplication", 1]):
            with self.subTest(kind=kind):
                block = json.dumps({"@context": "https://schema.org", "@type": kind})
                with self.assertRaisesRegex(ValueError, "needs a non-empty @type"):
                    seo.schema_types(block)

    def test_llms_txt_missing_file_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            missing = Path(directory) / "llms.txt"
            self.assertEqual(
                seo.check_llms(missing, {f"{seo.ORIGIN}/guides/raycast-hotkey-conflict/"}, {}, set()),
                ["llms.txt: missing file"],
            )

    def test_llms_txt_requires_all_sitemap_guide_urls(self):
        guide = f"{seo.ORIGIN}/guides/raycast-hotkey-conflict/"
        with tempfile.TemporaryDirectory() as directory:
            llms = Path(directory) / "llms.txt"
            llms.write_text("# Keyclash\n\n- [Website](https://keyclash.app/)\n", encoding="utf-8")
            self.assertEqual(
                seo.check_llms(llms, {f"{seo.ORIGIN}/", guide}, {}, set()),
                [f"llms.txt: missing guide URL {guide}"],
            )

    def test_llms_txt_rejects_broken_and_non_canonical_links(self):
        guide = f"{seo.ORIGIN}/guides/raycast-hotkey-conflict/"
        with tempfile.TemporaryDirectory() as directory:
            llms = Path(directory) / "llms.txt"
            llms.write_text(
                "\n".join([
                    "# Keyclash",
                    f"- [Raycast]({guide})",
                    "- [Broken](https://keyclash.app/guides/missing/)",
                    "- [HTTP](http://keyclash.app/)",
                ]),
                encoding="utf-8",
            )
            self.assertEqual(
                seo.check_llms(llms, {f"{seo.ORIGIN}/", guide}, {}, set()),
                [
                    "llms.txt:3: missing local link or asset 'https://keyclash.app/guides/missing/'",
                    "llms.txt:4: expected a URL at https://keyclash.app: 'http://keyclash.app/'",
                ],
            )

    def test_proxied_umami_script_is_allowlisted_only_for_same_origin_scripts(self):
        for source in (
            '<script defer src="/u/script.js"></script>',
            '<script defer src="/u/script.js?v=1"></script>',
            '<script defer src="https://keyclash.app/u/script.js?v=1"></script>',
        ):
            with self.subTest(source=source):
                self.assertEqual(self.reference_errors(seo.Page(source)), [])

        for source in (
            '<script src="/u/other.js"></script>',
            '<script src="/u/script.js#frag"></script>',
            '<script src="http://keyclash.app/u/script.js"></script>',
            '<script src="https://example.com/u/script.js"></script>',
            '<img src="/u/script.js">',
            '<link rel="stylesheet" href="/u/script.js">',
        ):
            with self.subTest(source=source):
                self.assertTrue(self.reference_errors(seo.Page(source)))

    def test_guides_hub_requires_collection_schema_and_website_og_type(self):
        page = seo.Page(
            "<head>"
            "<title>Guides | Keyclash</title>"
            '<meta name="description" content="Guides hub">'
            '<link rel="canonical" href="https://keyclash.app/guides/">'
            '<meta property="og:type" content="article">'
            "</head>"
        )
        seo.check_page(seo.SITE / "guides/index.html", page, set())
        self.assertIn("incorrect og:type", page.errors)
        self.assertIn("missing JSON-LD types: BreadcrumbList, CollectionPage, ItemList", page.errors)


if __name__ == "__main__":
    unittest.main()
