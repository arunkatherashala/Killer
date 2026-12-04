# Killer for VS Code

Support for the Killer scripting language (`.killer` files).

* Syntax highlighting: keywords, strings with escapes and `k"..{x}.."` interpolation,
  `#`, `//` and `--` comments, numbers, operators, builtin names.
* Snippets for functions, classes, loops, `try/catch`, `match`, and `test "name" { }` blocks.
* Language configuration: brackets, auto-closing pairs, comment toggling, indentation rules.
* Language server (`killer lsp`, or the stand-alone `killer_lsp`): diagnostics from the real compiler,
  completion, hover, go-to-definition and the outline. Without the server, highlighting, snippets and
  bracket/comment handling still work.

The extension has no npm dependencies: `client/extension.js` is a small LSP client (Content-Length framed
JSON-RPC over stdio) that only uses Node built-ins and the `vscode` module the extension host provides.

## Install

1. Build Killer: `cargo build --release --bin killer` in the crate root (`SOURCE/src/v2-rust/killer`) and put
   `target/release/killer` on your `PATH`, or set `killer.server.path` to it.
2. Build the package (Python 3, no Node or `vsce` needed):

   ```
   python package_vsix.py            # -> dist/killer-lang-0.1.0.vsix
   python package_vsix.py --out X    # X is a .vsix file name or a folder
   python package_vsix.py --check    # validate package.json and the client only
   ```

   The script checks the `package.json` fields VS Code requires (`name`, `publisher`, semver `version`,
   `engines.vscode`, `main`, `activationEvents`, contributed files) and that the client only `require()`s Node
   built-ins and `vscode`, then writes the same layout as `vsce package` (`[Content_Types].xml`,
   `extension.vsixmanifest`, `extension/...`). Timestamps are fixed and entries stored, so the same sources give
   a byte-identical file.
3. Install: `code --install-extension dist/killer-lang-0.1.0.vsix`, or *Extensions: Install from VSIX...* in the
   command palette. Reload, open a `.killer` file.

To try it without touching your normal VS Code setup, give `code` a throw-away profile:

```
code --extensions-dir C:/tmp/kx --user-data-dir C:/tmp/ku --install-extension dist/killer-lang-0.1.0.vsix
code --extensions-dir C:/tmp/kx --user-data-dir C:/tmp/ku --list-extensions --show-versions
code --extensions-dir C:/tmp/kx --user-data-dir C:/tmp/ku some_file.killer
```

## Settings

| Setting | Default | Meaning |
|---------|---------|---------|
| `killer.server.path` | `killer` | Server executable; `killer` runs as `killer lsp`, a `killer_lsp` path takes no subcommand; empty disables the server |
| `killer.server.args` | `["lsp"]` | Arguments for the server executable |

Command: *Killer: Restart Language Server*. Server output and errors go to the *Killer Language Server* output
channel; if the executable is not found you get one warning saying so.

## Validation

`python test/validate.py` loads every JSON file with `json.load`, compiles the grammar regexes and
checks that the grammar covers the language keywords and all three comment styles.

`cargo test --test vscode_extension` (crate root) checks the files, runs `package_vsix.py`, reads the `.vsix`
and checks the manifest, content types and file list, and that the JavaScript requires no npm packages.

### Smoke test inside VS Code

```
python test/smoke/run_smoke.py --killer path/to/killer.exe [--work DIR]
```

builds the `.vsix`, installs it into a fresh profile under `--work` (default `dist/smoke`; it never uses your
own extensions folder or settings), then starts VS Code with `--extensionTestsPath test/smoke` to run
`test/smoke/index.js` in the extension host: the `.killer` file gets language id `killer`, the extension
activates, `killer lsp` starts, diagnostics arrive for a broken file and clear after an edit, hover,
go-to-definition and completion answer. VS Code opens a window for a few seconds and closes it itself; the
script exits non-zero on any failed check (results in `<work>/smoke_result.json`). Last run: VS Code 1.149.0 on
Windows, all checks passed, and `--no-server` (server path pointing at a missing file:
language id, activation and snippets still work, no diagnostics) passed too.
