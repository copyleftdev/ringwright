# Ringwright showcase

A static Three.js showcase with four Ringwright-generated models, solid/edge/section views, image fallbacks, STEP downloads, and source credits.

```sh
npm ci
npm run dev
```

For production verification:

```sh
npm test
npm run build
npm run preview
```

`dist/` is the deployable output. Relative asset paths support GitHub Pages repository subpaths. The Pages workflow builds this directory; select **GitHub Actions** as the repository's Pages source to enable deployment.

`public/models/evidence.json` records model validation evidence. Each `public/downloads/*.json` is a creation transaction: create its named empty document before applying it with the OCCT backend. Dimensions are explicit modeling assumptions. The section view clips the browser rendering only.

Photo attribution appears in [credits.html](credits.html). Four fallback images are native CAD renders. Manrope is self-hosted with its OFL license; Three.js notices are retained in `public/THREE-LICENSE.txt`.

## Search and sharing

Both HTML pages include their own title, description, canonical URL, Open Graph and large-image social cards. `public/social/ringwright-og.png` is a 1200 × 630 preview rendered from the actual bracket mesh. It can also be uploaded in the repository's Settings → General → Social preview.

`public/sitemap.xml` lists the canonical pages. `llms.txt` provides a concise guide for AI tools; `llm.txt` is a compatibility copy. The build generates `llms-full.txt` from the public README and usage guide. `index.md` supplies a readable overview without JavaScript. `npm test` checks metadata, links, image dimensions, and structured data.

This is a GitHub Pages **project** site. Crawlers read `https://copyleftdev.github.io/robots.txt`, not a file under `/ringwright/`. No project-level robots file is shipped. A domain owner can add this line to the root robots file, preserving any existing rules:

```text
Sitemap: https://copyleftdev.github.io/ringwright/sitemap.xml
```

The sitemap can also be submitted directly through a verified Search Console property. Domain verification and repository social-preview uploads are account settings, not site build outputs. Search indexing, rich results, social cache refreshes, and adoption of llms.txt are controlled by the respective services; metadata does not guarantee placement.

References: [Open Graph](https://ogp.me/), [llms.txt proposal](https://llmstxt.org/), [Google robots.txt guidance](https://developers.google.com/search/docs/crawling-indexing/robots/intro).
