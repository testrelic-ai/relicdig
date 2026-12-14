# The RelicDig site

Source of https://testrelic-ai.github.io/relicdig/, deployed by `.github/workflows/pages.yml` after each release, so the site describes what the installers give: it builds `main` once it has checked that `main`'s site files are the latest release's. To publish a site-only fix between releases, start the `pages` workflow by hand on `main`.

- `public/`: the landing page (`index.html`, `site.css`, `site.js`), favicon, social image and sitemap. Plain HTML, CSS and JavaScript: no build step, no framework, no third-party requests.
- `demo/`: the live demo, a real run of `examples/shop-node` laid out like a run folder (`results.json`, `lcov.info`, `cobertura.xml`, `summary.md`, `report/data.js`). The build adds the current report template as `demo/report/index.html`.
- `build.sh`: assembles the site with the screenshots from `docs/images`, the logos from `docs/assets` and `llms.txt`.

Preview locally:

```sh
bash site/build.sh /tmp/relicdig-site   # a new or empty folder; build.sh never deletes anything
# then open /tmp/relicdig-site/index.html, or serve the folder with any static server
```

Refresh the demo after a change to the report's data format: run `relicdig run` and `relicdig suggest` in `examples/shop-node`, copy the run's `results.json`, `lcov.info`, `cobertura.xml`, `summary.md` and `report/data.js` here, and replace absolute paths with `examples/shop-node` (the run records where the project lives on your machine). Leave out `base_url` if it names a non-public endpoint.
