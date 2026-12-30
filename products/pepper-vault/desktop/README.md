# Pepper Vault desktop

The window of Pepper Vault for macOS and Windows. **A preview for invented data
only, not signed.** Instructions for trying a build are in
[README.ru.md](./README.ru.md) (in Russian).

| Directory | Content |
| --- | --- |
| [logic](./logic/src/desk.rs) | Everything the window does, without a window: the session, the list, saving through the [store](../core/store/README.md), the clipboard, the idle lock, the password generator. Tested on all three systems |
| [page](./page/app.js) | The page: HTML, CSS and JavaScript without a build step. Every text is in [texts.js](./page/texts.js), in Russian and English |
| [shell](./shell/src/main.rs) | The window in Tauri 2: the dialog, the clipboard and the menu of the system. macOS and Windows only |
| [dev](./dev/src/main.rs) | A server that shows the page in a browser over the same logic. Not part of a build |
| [tests](./tests/page.test.mjs) | The page in Chromium, and [the path of the owner](./tests/walk.js) that a finished build walks too |

## Boundaries

- The page has one way into the program, the command `call`. It names no path:
  files are chosen in the dialog of the system or by their number in the recent
  list. No other command of Tauri is open to it.
- The policy in [tauri.conf.json](./shell/tauri.conf.json) lets the page load its
  own files and nothing else. The window follows no link and opens no other.
- A protected value reaches the page only after Show, while it is edited, or from
  the generator. The Copy button passes the page by. Copying or cutting a shown
  secret by the keys goes through the program too, so the clipboard is cleared
  after 30 seconds. Such a value cannot be dragged and has no context menu, which
  could look it up or search the web for it.
- An answer to a question from before the database was locked is dropped.
- The password can have several lines. They are kept, with `\n` as the line end.
  The other inputs of one line refuse such a text and change nothing.
- After locking, the program has dropped the key and the content, and the page its
  elements and variables. **Not covered:** copies that the browser engine, the
  system or a library made in memory, and swapped memory.
- A failure is a code and a technical detail: texts of the program and the system,
  names of files and fingerprints. Nothing writes a log.
- Opening and saving run outside the thread of the window. Meanwhile every other
  request is refused and the window does not close.
- "Saved" appears only after the store has confirmed the new version.

## Checks

Run `bash ../scripts/check.sh desktop`, then `cargo build --package
pepper-vault-desktop-dev` and `node --test tests/page.test.mjs` (Node 20.11 or
later, `CHROME` names the browser). On Linux the shell is audited and not compiled.
To look at the page, start the dev server with an empty directory and open the
address that it prints.

CI builds the application on macOS and Windows and starts it with `--probe FOLDER`.
The window then walks through its own page with invented data in that folder, and
`probe-report.json` in the archive says what it saw.

## Licenses

GPL-3.0-only. Two more licenses are accepted for this workspace alone, both for
unmodified crates from crates.io:

| License | Crates |
| --- | --- |
| MPL-2.0 | `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`, `option-ext` |
| BSL-1.0 | `clipboard-win`, `error-code` |
