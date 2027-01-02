# Killer landing page

`index.html` is a self-contained landing page (no build step, no dependencies) for the Killer language.

## Preview locally

Just open `website/index.html` in a browser, or serve the folder:

```sh
cd website
python -m http.server 8000   # then open http://localhost:8000
```

## Deploy (GitHub Pages)

GitHub Pages serves from the repository root or `/docs` on the main branch, not `/website`. To publish
this page, pick one:

1. **Copy it:** copy `website/index.html` to the Pages source you configure (e.g. a `docs/` folder or a
   dedicated `gh-pages` branch), then enable Pages in the repo settings.
2. **Custom domain / host:** upload `website/index.html` to any static host (Netlify, Vercel,
   Cloudflare Pages, S3, etc.) — it is a single file.

The install commands on the page download from the latest tagged release; publish a release first so
the one-line installers work (until then the page tells visitors to build from source).
