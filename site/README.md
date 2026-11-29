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
