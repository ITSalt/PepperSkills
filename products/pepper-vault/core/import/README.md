# Pepper Vault import

Makes drafts of entries from the bytes of a TXT or dotenv file. It is pure logic:
the crate is `no_std`, so it reads no files, starts no processes and knows neither
the network nor the environment. The window that shows the drafts and the writing
into a database are not here. Use synthetic data only.

What can be read in one way only becomes a draft. Everything else is an `Issue`
for the owner, and `finish` gives no drafts while one is left.

## Steps of a caller

| Step | Call |
| --- | --- |
| Read | `Import::new(bytes, Format, Encoding)`. The owner names the format and an encoding other than UTF-8 |
| Show | `report()` for lines and issues, `drafts()` for the drafts so far, `text(line)` and `value_of(line, name)` to reveal one |
| Decide | `decide(&Decision)`, then show again. A decision that does not fit is refused and changes nothing |
| Undo | Read the bytes anew and repeat the other decisions |
| Finish | `finish()` gives every `Draft`, or the issues that are left |

Lines are counted from 1. A draft keeps its `id`.

A `Draft` has the parts of `Edit::AddEntry` and `Edit::SetField` of the
[contract](../codec/src/lib.rs). Three things are left to the caller:

- **Protect every field that is not `Title`, `UserName` or `URL`.** The import does
  not judge what is a secret.
- A draft from a dotenv file has no title. Offer the name of the file.
- `environment` is not a part of the title. Show it, or add it to the title.

## Balance of lines

Each line has exactly one `Role`: a field, a note, a comment, blank, skipped or
open. `partial` marks a line of which some text is in no draft: a comment after a
value, or what the owner cut off. Comments are in no draft. The owner can put any
line into a note, a comment too.

These changes are made without a question:

- spaces around a value and a name are left out;
- lines of one value or note are joined with LF, whatever ends them in the file;
- in dotenv, quotes around a value are left out, and `\n` in double quotes becomes
  the end of a line;
- the colon after a heading is left out.

## TXT

Empty lines and lines such as `-----` divide blocks. Each block is a draft.

| Line | Becomes |
| --- | --- |
| The first one, if fields follow | The title |
| A usual name with `:`, `=` or a dash between spaces | A field. The names are in [labels.rs](./src/labels.rs), in Russian and English |
| `NAME=value` in capitals or with `_` | A field of that name, read as in dotenv |
| An `http` or `https` address alone | `URL` |
| `-----BEGIN X-----` to `-----END X-----` | One value. Its name stands before it or is `X` |
| `note: text` and the like | A line of the note, as it is written |
| `# text` | A comment, if all else in the block is variables. Otherwise open |

All else is open, with the reason in `Doubt`: a value without a name, a name that
is not usual, two fields in one line, quotes that may belong to the value. A block
without a heading is an issue too, since it may belong to the block before it.

The title, the login and the address are not hidden later, so a password must not
get into them unseen. A login is letters, digits and `._-+@$`, with one backslash at
most, as in `DOMAIN\name`. Any space or other sign in it is a question, and so is a
space, `,`, `;`, `|` or a login in an address. In every field a second known name is
a question, with a sign after it or between two other things: `a; password: b`,
`a password b`.

## dotenv

The whole file is one draft. `export`, spaces around `=`, quotes and values over
several lines in quotes are read. `$NAME`, `$(command)` and backquotes are text. A
comment begins with `#` at the start of a line or after a space, so `a#b` is a
value. If quotes or brackets are open before that sign, as in `$(printf 'a # b')`, the
owner decides. Programs disagree about a backslash other than `\n` in double quotes, so
the owner decides. So does a value in quotes that takes in a line which looks like
another variable.

## Issues and their decisions

| Issue | Decisions |
| --- | --- |
| `Lines` | `Field`, `Two`, `Note` or `Skip`. `Take` says what of the lines is the value |
| `RepeatedName` | `Choose` one and skip the others, `Rename`, `Move`, or `Split` |
| `RepeatedTitle` | `Confirm`, `Title`, or `Move` to join them |
| `NoTitle` | `Title`, `Confirm`, or `Move` to the draft before it |
| `Environments` | `Split` or `Together`, after `Environment` corrected the proposal |

Environments are found in headings, comments, names and settings such as
`APP_ENV=stage`, but not in other values, addresses included. The words are in
[environment.rs](./src/environment.rs). Lines below a mark such as `# prod` get its
environment. A comment after a value is about its own line only.

`Split` gives lines without an environment a draft of their own, also where the
others have a single one. Open lines go along, so it does not matter what is decided
first. From then on a line and its draft have one environment: `Environment` moves
the line to the right part, and what is put into a draft gets the environment of
that draft.

`Two` makes two fields of one line, such as `a / b`, `a | b`, `a, b`, `a; b` or `a b`.
The owner, or a proposal of the window, says which characters are which. The line
has one role in the report, of the kind `Two`, and both fields stay in one draft.
To change it, decide `Two` again.

## Encodings and limits

UTF-8, UTF-16 in both byte orders and Windows-1251, each with or without its byte
order mark. Nothing is replaced: wrong bytes, a mark of another encoding and
control characters are refused with the number of the line. A file has at most
1 MiB (`LIMIT`).

## Secrets

`Debug`, refusals and the report hold numbers and kinds, no text of the file. Names
that come from a file are hidden in `Debug` too. The text and the values are erased
when they are dropped. Names of fields, and titles that the owner enters, are not.
The bytes of the file belong to the caller, who erases them.
