<h1 align="center">
  <a href="https://mddog.dev"><img src="assets/logo.webp" width="160" alt="Logo"/></a><br/>
  mddog
</h1>

<p align="center">
  <a href="https://github.com/qu8n/mddog/releases/latest"><img src="https://img.shields.io/github/v/release/qu8n/mddog" alt="Latest release"/></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/qu8n/mddog" alt="License"/></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-lightgrey" alt="Platform: macOS and Linux"/>
  <img src="https://img.shields.io/badge/built%20with-Rust-orange?logo=rust" alt="Built with Rust"/>
</p>

<p align="center">
  Read Markdown in your terminal like it's on GitHub or Obsidian.
</p>

<p align="center">
  <a href="https://mddog.dev"><picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.webp">
    <img src="assets/demo-light.webp" width="100%" alt="demo.md three ways: raw with cat, rendered by glow, and rendered by mddog with real fonts, a diagram, a photo of a dog, and math"/>
  </picture></a>
</p>

## Why mddog?

|                                        | mddog | Text-based terminal viewers | Code editor preview |
|----------------------------------------|:-----:|:---------------------------:|:-------------------:|
| Stays in the terminal                  | ✅    | ✅                          | 🚫                  |
| Uses regular fonts, not just monospace | ✅    | 🚫                          | ✅                  |
| Shows headings in different sizes      | ✅    | Some                        | ✅                  |
| Draws diagrams and math as graphics    | ✅    | 🚫                          | Some                |
| Shows images, not just links           | ✅    | Some                        | ✅                  |
| Reloads automatically when you save    | ✅    | Some                        | ✅                  |

<sub><em>Compared in December 2026 to terminal viewers like glow, leaf, mdcat, Frogmouth, and rich-cli, and to the built-in Markdown previews in VS Code, Cursor, Zed, and JetBrains IDEs.</em></sub>

## Features

- **Renders GitHub Flavored Markdown:** real fonts, tables, Mermaid diagrams, math, and images
- **TUI with GUI-like features:** table of contents, find in page, file picker, and live reload
- **Mouse support:** click links and buttons, select text, and scroll with the mouse wheel
- **Keyboard-first:** Vim-style key bindings to navigate and find text, plus Vimium-style link labels
- **Comments:** comment on parts of a page, then paste your comments to an AI agent with the file and line numbers
- **Configurable themes:** use built-in GitHub and Obsidian themes or write your own

See the [docs](https://mddog.dev/docs) for more.

## Docs

- [Installation](https://mddog.dev/docs#requirements)
- [Feature details](https://mddog.dev/docs/markdown)
- [Claude Code plugin](https://mddog.dev/docs/claude-code)
- [Configuration](https://mddog.dev/docs/config)

## Credits

Logo by [@daymelon](https://instagram.com/daymelon), commissioned for mddog and not covered by MIT.
