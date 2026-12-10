# Keyclash website

The static homepage at https://keyclash.app contains the Mac download, a 24-second launch video, and an interactive shortcut map.

## Local preview

From this folder, run:

```sh
python3 -m http.server 8000 --bind 127.0.0.1
```

Open http://127.0.0.1:8000. The site has no build step. The page loads its fonts, artwork, launch video, and keyboard demo from this folder.

## Page files

- `index.html` contains the page, download links, transcript, and installation guide.
- `homepage.css` defines the layout and keyboard states.
- `keymap.js` runs the example keyboard. Its sample data is independent of the visitor’s Mac.
- `media/` contains the keycap artwork, launch video, and video poster.
- `fonts/` contains the local fonts and their SIL Open Font Licenses.
- `share.jpg` supplies the social link preview.
- `robots.txt` allows crawlers and points to `sitemap.xml`, which lists the canonical URLs and last update dates.
- `llms.txt` summarizes Keyclash and links to downloads, troubleshooting guides, and the source.
- `guides/` contains the troubleshooting guides and their shared stylesheet.

## Check the site

Run both checks from the repository root.

```sh
python3 scripts/check-site-seo.py
python3 -m unittest scripts/test_check_site_seo.py
```

The checker reads the crawl files, page metadata, structured data, and local links and assets. The unit tests check the site and exercise fixtures with invalid metadata and asset URLs.

## Publish

Run `scripts/deploy-site.sh` from the repository root to publish the committed site. Use `--dry-run` to compare against the live release or `--rollback` to restore the previous release.

To serve `sitemap.xml` as `application/xml`, add the sitemap location block to the Keyclash `server` block in the VPS file mounted as `/etc/nginx/conf.d/default.conf`. Confirm `nginx -T` in the container shows the new location before reloading nginx. [Sitemap location block](../scripts/nginx/keyclash-sitemap.conf)
