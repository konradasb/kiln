# Website of Kiln

The main page and the documentation of Kiln, as static files for any web server. The build reads the
Markdown files in [`docs/`](../docs), the [OpenAPI document](../docs/openapi.json) and the published
[benchmark results](../docs/benchmarks). There is no second copy of any text or number.

## Commands

The site needs Node.js 22.13 or later.

```console
$ npm ci --ignore-scripts
$ npm run develop
http://localhost:4180/kiln/
```

| Command | Purpose |
|---|---|
| `npm run develop` | serves the site, and builds it again after a change. Reload the page to see it |
| `npm run build` | writes the site to `dist` |
| `npm run check` | format, lints, types, tests, build, and the check of the result |
| `npm run format` | formats the code |
| `npm run brand` | writes the logo and the icons again |
| `npm run images` | draws the preview image in `assets` again. This needs Chrome, whose path can be in `CHROME` |

`npm run check` fails if:

- a page of the navigation does not exist, or a document links to a missing file;
- a link or an anchor in the site leads nowhere, or an ID is not unique;
- a page would load something from another host;
- a page mentions a private host, and is not in
  [`private-names.ts`](source/documents/private-names.ts).

## Pages

A document becomes a page only if a list names it. A test fails for a new file in `docs/` or
`docs/decisions` that is neither in these lists nor in one of the lists of unpublished files in
`inclusion.ts`.

| To publish | Change |
|---|---|
| a guide or a reference | `NAVIGATION` in [`catalogue.ts`](source/documents/catalogue.ts), and the index in [`docs/README.md`](../docs/README.md), which must have the same groups and pages |
| a decision record | `PUBLISHED_DECISIONS` in [`inclusion.ts`](source/documents/inclusion.ts) |
| a post of the blog | a file in [`docs/blog`](../docs/blog), and `POSTS` in `catalogue.ts` with its date and a summary |
| the notes of a release | `RELEASE_NOTES` in `catalogue.ts`, and `LATEST_RELEASE` in [`repository.ts`](source/repository.ts) |

A page about a feature starts with a working example. These sections follow, as far as the page needs
them, and a test checks their order:

1. Configuration
2. Requirements, and the subjects of the page
3. Performance
4. Failures
5. Limits
6. Security
7. API
8. Internals, with the crates and the decision records

A link in a document works on GitHub and on the site:

- a link to a published file leads to its page;
- a link to a table of the JSON Schema, such as `#disks`, leads to the fields of this table;
- a link to any other file leads to GitHub;
- a link to a file that must stay private becomes plain text. `inclusion.ts` lists these files.

After a release, change `LATEST_RELEASE` in [`repository.ts`](source/repository.ts), and update the
answers in [`questions.ts`](source/pages/main-page/questions.ts).

## Hosting

All links are relative, so the content of `dist` works at the root of a host and below any path. Set
the final address for the build:

```bash
KILN_SITE_URL=https://example.com/kiln/ npm run build
```

The workflow [`website.yaml`](../.github/workflows/website.yaml) publishes the site on GitHub Pages
after each change on `main`. It starts to work when Pages is enabled in the settings of the
repository, with GitHub Actions as the source.

The address is necessary for the canonical links, for the preview image, for the feed of the
blog, and for the links of `404.html`, which a server returns at any depth.

## The logo

A guest in its process on a host: the square is the guest, and each layer around it has a lit and a
shaded wall. A gap separates each layer from the next one.

[`logo.ts`](source/brand/logo.ts) is the only source of the mark and the letters. `npm run brand`
writes all files from it, and a test fails if one is out of date:

| File | Use |
|---|---|
| [`docs/assets/logo.svg`](../docs/assets/logo.svg) | the README of the repository |
| `docs/assets/avatar.svg`, `avatar.png` | the avatar on GitHub, which is set by hand |
| `assets/icon.svg`, `icon.png` | tabs |
| `assets/icon-180.png` | the home screen of a phone |

The header of the site and the preview image draw the logo from the module. After a change, also run
`npm run images`, which needs Chrome.

- **Grid:** 4 units. The mark has 56 × 56: a guest of 24, walls of 12 and gaps of 4. A favicon has
  whole pixels, with walls of 3 and gaps of 1. The strokes of the letters have 8, the gaps
  between them 6, and the word is 16 from the mark.
- **Colours:** `#db5518` for the guest, `#f28b50` for lit walls and `#b23f0b` for shaded ones. Tabs have
  their own tones, with a contrast of at least 3:1 in light and dark mode. On orange, the mark has one
  colour, white or ink.
- **Letters:** the colour of the text. In the README, they are orange, because GitHub shows one file on
  white and on `#0d1117`. The contrast is 3.9:1 and 4.8:1, and no colour has more than 4.35:1 on both.
- **Minimum size:** 16 px for the mark, and a height of 20 px with the letters.
- **Clear space:** 12 units, which is a wall, on each side.

## The image of the README

`npm run readme` writes [`docs/assets/layers.svg`](../docs/assets/layers.svg) from the drawing of the
layers. A test fails if the file is out of date. The labels are outlines, because an image on GitHub
cannot load a font, and the colours suit both of its backgrounds. A new character in a label needs an
entry in [`glyphs.json`](source/readme/glyphs.json).

## Design

**Each drawing has a form that follows from what it explains.** They share the lines, the palette, the
type and the labels. Only the layers and the memory are exploded views, because only they explain what
lies on what:

| Drawing | Form | Rule |
|---|---|---|
| [host](source/figures/vm-host.ts) | a wall of screens, one for each VM | the area of a screen is the memory of the VM. Its program is an example |
| [layers](source/figures/layer-stack.ts) | an exploded view | a layer in stripes exists once for each VM, and a layer in one piece is shared |
| [fork](source/figures/fork-bands.ts), in the first post of the blog | one band that splits into ten | the length of the animation is the time, 60 times slower |
| [live copy](source/figures/copy-passes.ts) | rows of pages that become shorter | a write during a pass is a page of the next pass |
| [memory](source/figures/clone-sheets.ts) | a block, and a sheet above it for each clone | the heights are MiB, to scale |
| [1,000 VMs](source/figures/vm-wall.ts) | a wall of dots on which the VMs form dancers | one dot is a VM, and each VMM starts them at its measured rate |

- Measured times are bars from zero on a linear scale: a shorter bar is a shorter time. The value
  stands at the end of the bar. The numbers come from the published results.
- What is not measured says so: the number of pages in the live copy is an example, and the clones
  between the first and the last one are evenly spaced.
- The programs of the host run only while the wall is visible, and a button pauses them. The layers
  come apart while the reader scrolls. Both stand still if the reader prefers reduced motion.
- The drawing of the layers states facts of `docs/ARCHITECTURE.md` and `docs/threat-model.md`, and
  the one of the live copy those of decision 0107. Change them together. A drawing whose labels would
  be too small on a phone has a second version.
- The comparison moves an operation to the group "Kiln is level or behind" by itself, with the rule
  of the README: the 95% intervals must not overlap.
- The orange of the logo, `#db5518`, is the only colour, and marks one thing at a time: Kiln in a
  drawing, the guest, the current page, the best result of a row. Other VMMs are grey, and have their
  name next to them.
- A drawing with a key marks the part to which an entry of the key belongs, for the pointer and for the
  keyboard. A drawing with its labels on it does not react.
- Two parts are orange: the host at the top, and the source code.
- Text on orange is ink, because white has a contrast of only 3.9:1 there. Orange is no colour for
  text either. The windows on the orange field are white in both modes.
- Corners are square, and there are no shadows. Size and space give the order of a page. A line only
  separates rows and sections.

The text is in Instrument Sans, and code in Commit Mono. The colours, sizes and distances are in
[`tokens.css`](source/styles/tokens.css).

Light and dark mode have the same rank. The pages work without JavaScript, except for the search, the
copy buttons and the filters.

## Marks of other projects

The marks stand only next to the name of their project. They belong to their owners, and do not imply
an endorsement of Kiln. Their shapes and colours are unchanged.

| Mark | Source | Licence of the source |
|---|---|---|
| [Firecracker](assets/logos/firecracker.svg) | [`fc_logo_icon.svg`](https://github.com/firecracker-microvm/firecracker/blob/main/docs/images/fc_logo_icon.svg) of its repository, unmodified | Apache-2.0 |
| [Cloud Hypervisor](assets/logos/cloud-hypervisor.svg) | an extract: the blue line of the [picture of its organisation](https://github.com/cloud-hypervisor.png) on GitHub, traced, without the words below it | none stated |
| [GitHub](source/brand/github-mark.ts) | [`mark-github-16.svg`](https://github.com/primer/octicons/blob/main/icons/mark-github-16.svg) of Octicons, unmodified | MIT |

## Implementation

The generator is a TypeScript program that Node.js runs directly. A framework would add several
hundred packages to a site whose pages need less than 20 KB of JavaScript, and would not make the
main tasks easier: the links of the repository, and drawings of the measurements.

| Package | Purpose |
|---|---|
| `marked`, `github-slugger` | Markdown, and the anchors of GitHub |
| `highlight.js` | colours of code, at build time |
| `beautiful-mermaid` | Mermaid diagrams as SVG, at build time and without a browser |
| `pagefind` | full-text search in static files. A browser loads only the parts that a query needs |
| `@fontsource-variable/*` | the fonts, which are a part of the site. All have the SIL Open Font License |
| `typescript`, `@biomejs/biome`, `@types/node` | types, format and lints, as in `sdk/typescript` |

No package needs an installation script.

| Path | Content |
|---|---|
| `source/build.ts`, `develop.ts`, `check.ts`, `brand.ts`, `readme.ts`, `images.ts` | the commands |
| `source/brand` | the logo, and the renderer of its PNG files |
| `source/documents` | the published documents, and the targets of their links |
| `source/markdown` | Markdown, code, diagrams and tabs |
| `source/benchmarks` | the benchmark results, and the rule for a claim |
| `source/figures` | the drawings |
| `source/pages` | the frame of all pages, the main page and the generated lists |
| `source/reference` | the page of the API, from the OpenAPI document |
| `source/browser` | the scripts of the pages |
| `source/styles` | the style sheets, which the build joins |
| `assets` | the icons and the preview image |
