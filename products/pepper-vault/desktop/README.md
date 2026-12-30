# Pepper Vault desktop

The window of Pepper Vault for macOS and Windows. **A preview for invented data
only, not signed.** Instructions for trying a build are in
[README.ru.md](./README.ru.md) (in Russian).

| Directory | Content |
| --- | --- |
| [logic](./logic/src/desk.rs) | Everything the window does, without a window: the session, the list, saving through the [store](../core/store/README.md) with the [KDBX codec](../core/codec/README.md), the clipboard, the idle lock, the password generator. Tested on all three systems |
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
- A secret reaches the page only after Show, while it is edited, or from the
  generator. The password is a secret whatever flag its field has in the file, and
  so is every field with the flag for protection. The list says that such a title
  or user name is hidden, and the search still finds it. The program never changes
  the flag of a field. The Copy button passes the page by. Copying or cutting a shown
  secret by the keys goes through the program too, so the clipboard is cleared
  after 30 seconds. Such a value cannot be dragged and has no context menu, which
  could look it up or search the web for it.
- A field whose value the page does not hold is not an empty field. The form says
  that it is hidden and takes no text for it before Show. Only the password can be
  replaced unseen: while its input is empty, it stays as it is.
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
- "Saved" appears only after the store has confirmed the new version. The store and
  the codec check it several times, and each check derives the key anew, so a save
  takes seconds.
- An entry is deleted only into the recycle bin. If a database keeps none, the
  deletion is refused.

## Checks

Run `bash ../scripts/check.sh desktop`, then `cargo build --package
pepper-vault-desktop-dev` and `node --test tests/page.test.mjs` (Node 20.11 or
later, `CHROME` names the browser). On Linux the shell is audited and not compiled.
To look at the page, start the dev server with an empty directory and open the
address that it prints. With `standin` as its second argument the server uses a
codec for tests, which is fast and encrypts nothing. The application does not
contain it. The tests of the page use it, except for the path of the owner, which
runs on a real file.

CI builds the application on macOS and Windows and starts it with `--probe FOLDER`.
The window then walks through its own page with invented data in that folder, and
`probe-report.json` in the archive says what it saw and how long each step took. It
fails unless the file is KDBX 4 without the texts of the walk in the open.

## Licenses

GPL-3.0-only. Two more licenses are accepted for this workspace alone, both for
unmodified crates from crates.io:

| License | Crates |
| --- | --- |
| MPL-2.0 | `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`, `option-ext` |
| BSL-1.0 | `clipboard-win`, `error-code` |
