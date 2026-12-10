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
    <source media="(prefers-color-scheme: dark)" srcset="assets/before-after-dark.webp">
    <img src="assets/before-after-light.webp" width="100%" alt="plan.md printed raw with cat, then rendered by mddog with a note, a diagram, a table, a diff, math, and a checklist"/>
  </picture></a>
</p>

## Why mddog?

|                                       | mddog | Text-based terminal viewers | Code editor preview |
|---------------------------------------|:-----:|:---------------------------:|:-------------------:|
| Stays in the terminal                 | ✅    | ✅                          | 🚫                  |
| Real fonts and heading sizes          | ✅    | 🚫                          | ✅                  |
| Diagrams and math drawn as graphics   | ✅    | 🚫                          | Some                |
| Images                                | ✅    | Some                        | ✅                  |
| Live reload                           | ✅    | Some                        | ✅                  |

<sub><em>Compared in November 2026 to terminal viewers like glow, leaf, mdcat, Frogmouth, and rich-cli, and to the built-in Markdown previews in VS Code, Cursor, Zed, and JetBrains IDEs.</em></sub>

## Features

- **Renders GitHub Flavored Markdown:** real fonts, tables, Mermaid diagrams, math, and images
- **TUI with GUI-like features:** table of contents, find in page, file picker, and live reload
- **Mouse support:** click links and buttons, select text, and scroll with the mouse wheel
- **Keyboard-first:** Vim-style key bindings to navigate and find text, plus Vimium-style link labels
- **Configurable themes:** use built-in GitHub and Obsidian themes or write your own

See the [docs](https://mddog.dev/docs) for more.

## Docs

- [Installation](https://mddog.dev/docs#requirements)
- [Feature details](https://mddog.dev/docs/markdown)
- [Claude Code plugin](https://mddog.dev/docs/claude-code)
- [Neovim plugin](https://mddog.dev/docs/neovim)
- [Configuration](https://mddog.dev/docs/config)

## Credits

Logo by [@daymelon](https://instagram.com/daymelon), commissioned for mddog and not covered by MIT.
