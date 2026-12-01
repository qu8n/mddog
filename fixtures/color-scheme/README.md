# Light and dark image variants

Each section shows the variant that matches the page's light or dark theme, on GitHub and in mddog: a day of sniffing, fetching and sunbathing under a light theme, or of zoomies, howling and dreaming under a dark one.
The magenta "bad dog" image is the `<img>` fallback, which shows only when no `<source>` matches, so it never shows here.

## `<picture>`

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="light.svg">
  <img alt="The fallback, shown when no source matches" src="fallback.svg">
</picture>

## Markdown images with `#gh-dark-mode-only` and `#gh-light-mode-only`

![The light variant](light.svg#gh-light-mode-only)
![The dark variant](dark.svg#gh-dark-mode-only)

## `<img>` with `#gh-dark-mode-only` and `#gh-light-mode-only`

<p align="center">
  <img alt="The light variant" src="light.svg#gh-light-mode-only">
  <img alt="The dark variant" src="dark.svg#gh-dark-mode-only">
</p>

## An SVG with `@media (prefers-color-scheme: …)` styles

![One SVG with light and dark styles](logo.svg)
