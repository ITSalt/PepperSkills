# Pepper Vault desktop

The window of Pepper Vault for macOS and Windows. **A preview for invented data
only, not signed.** Instructions for trying a build are in
[README.ru.md](./README.ru.md) (in Russian).

| Directory | Content |
| --- | --- |
| [logic](./logic/src/desk.rs) | Everything the window does, without a window: the session, the list, saving through the [store](../core/store/README.md) with the [KDBX codec](../core/codec/README.md), the clipboard, the locking, the earlier versions, the password generator, the import through its [parser](../core/import/README.md), the actions of agents. Tested on all three systems |
| [page](./page/app.js) | The page: HTML, CSS and JavaScript without a build step. Every text is in [texts.js](./page/texts.js), in Russian and English |
| [shell](./shell/src/main.rs) | The window in Tauri 2: the dialog, the clipboard and the menu of the system, and [its events](./shell/src/system). macOS and Windows only |
| [dev](./dev/src/main.rs) | A server that shows the page in a browser over the same logic. Not part of a build |
| [release](./release/src/main.rs) | Signs a release. Not part of a build. How the owner makes one is in [RELEASE.ru.md](./RELEASE.ru.md) (in Russian) |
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
  the flag of a field, except that a value entered by Add a setting is always protected. The Copy button passes the page by. Copying or cutting a shown
  secret by the keys goes through the program too, so the clipboard is cleared
  after 30 seconds. Such a value cannot be dragged and has no context menu, which
  could look it up or search the web for it.
- A field whose value the page does not hold is not an empty field. The form says
  that it is hidden and takes no text for it before Show. Only the password can be
  replaced unseen: while its input is empty, it stays as it is.
- Sleep, a locked screen and a switch to another user take the way of the Lock
  button: they drop the key and the content, empty the page and clear the clipboard
  if it still holds the copied value. An event never waits. A save that is under way
  ends first, and its result is told on the locked screen. If the computer falls
  asleep in the middle of one, that happens after it wakes up.
- macOS names the lock of the screen only by a notification that Apple does not
  document, `com.apple.screenIsLocked`.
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
- Going back to an earlier version is a decision of the store: the version that is
  replaced stays among the copies. The store keeps no dates, so this program writes
  down when it saved a version or saw it first, with its fingerprint, next to the
  state directory. Versions from before this list have no date.
- If the file is gone or does not open, the accepted version is offered, or the
  latest readable one if that copy is lost too. A damaged file stays among the copies.
- "Saved" appears only after the store has confirmed the new version. The store and
  the codec check it several times, and each check derives the key anew, so a save
  takes seconds.
- An entry is deleted into the recycle bin first. If a database keeps none, the
  deletion is refused. Only an entry in the bin can be deleted for good, after a
  question. It goes from the current database, and the earlier versions of the file
  still hold it: the question says so.
- An entry returns from the bin to its former group if the file names one that is
  still there. Otherwise the owner chooses. No entry is moved into the bin and no
  group is made in it. The window renames neither the bin nor the root group.
- The answer to a question needs a gesture of its own: the button ignores the rest of a
  multiple click and every press that began in the first 0.7 seconds, and a held key presses a
  button only once. Enter during such an early press does not count either. A press is
  forgotten when it ends, so the next click counts by its own moment. This holds for deleting, moving, returning and going back to an
  earlier version, wherever the button comes to lie.
- An import only reads its file, up to 1 MB, and leaves it where it is. The bytes and
  everything read from them belong to the session: every way to lock drops them, also
  while the dialog is open, and nothing of them is written down. The page gets titles,
  names of fields and numbers of lines, and a line or a value only after Show.
- Before an answer, each place of a question shows its title and what becomes of its
  parts. The title, the login and the address are in the open, as in the entry later,
  so a password that is offered as one of them is seen before it is applied. An answer
  can be applied only while the result of exactly this answer is on the screen.
- A line with several names is divided only at blanks, at a sign that stands alone and
  at a comma or a semicolon before a blank. A sign that touched a value and is left out
  is named before the answer. If a name stands in brackets or touches the text before
  it, the line is not divided and is offered as a note.
- An address with a login or a password in it, and a login or an address from the file
  that cannot be one, go to a protected field: `URL (hidden)` or `UserName (hidden)`.
  This holds for offers, for the removal of quotes and for corrections.
- What the import cannot tell is a question, and a reading on offer counts only after
  the owner applies it. One answer is for all places that are alike. Undo reads the
  bytes anew and repeats every answer but the last.
- An import is one save into a new group. Then the database is opened anew and compared
  with the table: if a value differs or the database cannot be read, the former version
  comes back, unless another program has changed the file meanwhile. If the import stays
  in the database, the window says so and does not offer it again. Every field is
  protected except the title, the user name and the address. While the owner chooses a
  version, an import waits like an entry in the form.
- A name of a group that is not saved yet waits for the choice of a version, like an
  entry in the form. If the chosen version does not have the group, the form says so
  and saving makes a new one.

## Two versions of one database

The comparison is in [choosing.rs](./logic/src/choosing.rs), the way to it and from it
in [versions.rs](./logic/src/desk/versions.rs) and the screen in
[choose.js](./page/choose.js).

- A new version is one of the two, its foundation, with edits that bring values of the
  other one. The program tries the edits in memory, checks that each answer holds, and
  shows what comes of them. Only that plan can be written: the store accepts the
  foundation, then saves the edits as any other change.
- **The common version.** It tells which side has changed what. The store knows it after
  a conflict. If another program has changed the file, it is the version that this
  program accepted last, unless an earlier one is closer to the file. For a copy next to
  the database it is an earlier version that is closer to the copy than the present one.
  An entry that both sides have or have deleted for good rules out versions from before
  it. If several are equally close, the one that proves most counts. No time tells which
  change is the later one. Up to 24 versions are tried, the latest first.
- **A proposal needs a proof.** The closest version is only a guess. The file of the other
  program has to prove that it was made on top of it: among the earlier values of an entry
  the state of that version is the last one, so the entry was changed once since, or it was
  not changed at all. An entry in the recycle bin proves it by the group that it came from,
  and a new entry or group if neither version has a deletion mark for it. Then a difference
  that one side has changed is proposed.
- **Without a proof it is a question.** So these are open: an entry that the other program
  has saved twice, deleted for good or moved outside the recycle bin, a group that it has
  renamed, and all that it has changed if it writes no earlier values, or if the settings of
  the database keep none or none as large as the entry. Open are also what
  both have changed, a deletion against a change, a value that this program has had before
  and that the other one has put back, and everything without a common version. Nothing is
  written before the owner has answered.
- No edit brings over an attachment, the earlier values of an entry, its icon and tags,
  and none removes or moves a group. They stay as they are in the foundation, which the
  screen says before the answer. Each attachment that the new version would lose needs a
  yes of its own, also when one version is taken as a whole.
- An entry that the foundation has deleted for good comes back with a new identity.
- Both versions stay in the store. Until the choice is carried out they are on a list
  next to the state directory, so that a lock, a failure or a copy that was moved away
  does not hide one of them. A version leaves the list without an answer only if each
  difference is a change of the other one and it has no attachment of its own. More than
  two versions come one pair after another.
- The program never changes a copy next to the database. The store refuses to write as
  long as it is there. **Not covered:** a database that is opened here for the first time
  with a copy next to it. The copy has to be moved first and is not compared.

## The backup and the phrase

The way to the [store](../core/store/README.md) is in [safety.rs](./logic/src/desk/safety.rs), the
screen in [backup.js](./page/backup.js).

- The owner chooses the folder once, and it stays in the settings. A copy is shown as made only
  after the store has written it, read it back, opened it and compared it. If the writing fails
  and a file is left, the window names it and says that it is no copy.
- The window reminds of a copy if there is none, if the last one is more than a week old or from
  before a change of the phrase, and if the store cannot tell. Nothing is copied by itself.
- A check opens a chosen file with a phrase and compares it with the database. It writes nothing.
- A copy is an ordinary database file. On another computer Open a file takes it, and that
  computer begins a history of its own. The store refuses to put a copy next to the database.
- A change of the phrase asks for the present one, although the database is open. A failure says
  which phrase opens the file: the former one, the new one, or that nobody knows.
- Earlier versions and copies keep the phrase that they had. A version in the file, or a copy
  next to it, that another phrase opens is a question about that phrase and not a damaged file.
  With the answer both are compared as usual. If the phrases of the two versions differ, the
  window says which one the database gets.
- The version of such a copy is in the store and on the list next to the state directory before
  the question. The window does not advise to move the file as long as the question is open.
  Not now puts it off, and each next opening asks again, also if the file is gone. There is no
  way to drop the version instead.
- If the owner takes a version with the former phrase, the database opens with it again. The
  window says so until the phrase is changed or confirmed. The note about it is a file next to
  the state directory and holds no phrase.
- No phrase is written down or stays in its field after the answer. The program holds the phrase
  of an open database, and a second one only until a choice between versions or a change that
  did not simply succeed is over.
- **Not covered:** going back to an earlier version with the former phrase from the list of earlier
  versions. A copy of the settings, the journal and the actions of agents: a backup is the
  database alone.

## The update

The logic is in [update.rs](./logic/src/update.rs), the panel in [update.js](./page/update.js).

- The page still has no way to the network. The program asks through the `curl` of the
  system, in a process of its own: only over HTTPS, without the settings of the user, and
  with `pepper-vault` as the only word about itself. It reads the tags of the releases, then
  `update.json` of the newest one if that is newer than itself.
- `update.json` holds the number of the version, what is new, and the size and SHA-256 of
  each file, under one Ed25519 signature. The open key is part of the build. The number is
  read from under the signature, so an old release under a new name is refused.
- A folder for this update is made next to the program, under a random name. The new version is
  loaded into the memory, and its file appears in that folder only after its size, SHA-256 and
  signature have been checked. A failed download leaves nothing. On macOS the two
  versions change places in one step. On Windows the running file moves into that folder and
  the new one takes its place.
- If the new version cannot take the place, or the system refuses to open it, the former one
  goes back, and the update can be tried again. If even that fails, the program says where
  the former version is.
- The folder is noted in `updates.json`, and so is each file, folder and link that the update
  makes in there, a file with its SHA-256. The next start removes only what is still exactly
  that. A file of somebody else stays, also under a name that the update uses, and so does the
  folder then. What an archive holds is known by unpacking it twice. A note counts only for a
  folder of this program at this place. Without one nothing is removed. So a part stays after a
  crash while the checked file is written, and the first update from a version without this list
  leaves the folder with the former version.
- The database is locked right before the replacement, and nothing opens one until the
  program ends. A save that is under way refuses the update. The page asks about a change in
  the form, an import and a choice between versions, and the program itself about an import.
  From this last look on the page takes no input until the program ends, or has refused and
  the page shows the state of the database after that. If the program does not tell that state,
  the form goes and a screen without inputs asks again.
- A check at the start comes at most once a day, also if it fails, and can be turned off. It
  fails in silence only if the network does.
- A build gets the key from `PEPPER_VAULT_UPDATE_PUBLIC` when it is compiled. Without it, as
  in the builds of CI, it asks nobody. Nothing at the start of the program changes the key
  or the address.
- **Not covered:** somebody who holds back new releases, since a version does not expire. A
  stolen key: there is one, without a second one to revoke it. A crash of the system on
  Windows between the two renames, which leaves the program in the folder of the update. A
  new version that starts and does not work: the former one is removed by then.

## The actions of agents

The rules, the journal and the connection are in [access](../core/access/README.md), the
start of a program and the call of an API in the [launcher](../launcher/README.md), and the delivery of
settings in the [receiver](../receiver/README.md). [agents.rs](./logic/src/agents.rs)
connects them to the open database, and [agents.js](./page/agents.js) shows them. macOS only:
on Windows the section says that actions are off, and nothing of it runs. For the owner:
[API-CALL.md](./API-CALL.md) and [DELIVERY.md](./DELIVERY.md).

- The page gets addresses, names of entries and fields, the program and its arguments. It never
  gets a value for an action, and none is in the journal or in the lists of this program.
- The owner chooses the program in the dialog of the system, and this program computes its
  SHA-256. It is compared when a request is allowed and by the launcher right before the start.
- An action runs a program or sends one GET to a pinned HTTPS address with the value of one field
  as the key. The launcher checks the address, the header and the statuses when the action is saved,
  with the same code as before the call. The request of an agent has to name the operation of that kind.
- The key of a call comes only from a field that the window hides until Show, and never from the
  title, the user name or the address. The form offers no other field, and saving refuses one. The
  same is checked when the action is shown and when a request is allowed, since another program can
  change the flag of a field: then the names of the entry are hidden and nothing is sent.
- The card of a call shows the address, the header that carries the key, the statuses, whether the
  server may have a private address, the entry and the name of the field. What goes out besides are
  the headers `Host`, `Accept: */*` and `User-Agent: pepper-vault`.
- The journal says of a call: accepted, rejected, the key was not sent, or no answer. The first is a
  success, the next two are failures, and the last one, after a broken connection or 10 seconds, is
  an unknown result that blocks the action until the owner settles it. The number of the status is
  not kept.
- A delivery replaces the file with the settings of a service on a server. Its settings are all fields
  of the entry whose names have capital Latin letters, digits and underscores. A value that the receiver
  would refuse is named by its field when the action is saved and before anything is sent.
- A target has a key of its own. It is made here, readable by this account only, and lies next to what the
  sender remembers in `targets`; `targets.json` lists the targets. The application puts the receiver
  into the home directory on the server. Every process of that account can change it there, so the
  command for the owner takes a copy as root, compares its SHA-256 and runs only the copy.
- The application asks the receiver for a plan as soon as the request is there, in a thread of its own.
  The card shows the server, the file, the account of the service, the environment and the names that are
  new, replaced or removed. Without a plan that is younger than 4 minutes Allow is off. Allow names the
  plan on the screen, and only that one is sent, once.
- A delivery ends as applied, which is a success, as rejected or not sent, which are failures, or as an
  unknown result. Before anything leaves, a file names the delivery of the request. So Find out can ask
  the receiver later, also after a restart, and closes the result without sending anything.
  As long as it is open, nothing else goes to that target.
- A request shows the action as it is saved, and exactly that is carried out. A change of the
  action, of the database or of its file revokes what waits. A database that was locked and
  opened again is another one for this, also if its file is the same.
- Locking in any way, Stop and the end of the program revoke all that waits. The page says
  why each request has ended. An action that has begun goes on: the window does not close and no
  update is installed until its end, two minutes at most.
- One request is shown at a time, over every screen and without taking the focus. Allow ignores
  the rest of a multiple click and every press that began in the first 0.7 seconds, like every
  answer here, and the Enter key at all times. Escape refuses, but only from inside the request.
- The owner can put a request aside. That is no answer: it waits, the line at the top shows the
  time left and brings it back. The next request has a card of its own.
- The path, each argument and the name of each variable are shown with every space and in a frame,
  and an empty argument is named. A tab, a line break and a character that cannot be seen have a sign.
- After each start of the program nothing is accepted before the owner turns it on. Connections
  to servers exist only while it is on. A check of a server connects once.
- Requests wait five minutes, and so does an idle database. A request does not keep it open.
- A server without a session of the launcher proves its name and the account. The task and the
  attempt are only what the agent claims, and the window says so.
- The command for a server is built by [static.sh](../core/access/static.sh) on Linux and put into
  the application by [build.rs](./shell/build.rs) from `PEPPER_VAULT_SERVER`, and the receiver from
  `PEPPER_VAULT_RECEIVER` in the same way. A build without one of them says that it has none.
- **Not covered:** an agent on this Mac. A call with a body, with parameters or with another method
  than GET, and one for dev or prod. A program that needs the network, other files or more than a minute.
A delivery to a server that is reached through another one, a restart of the service, and `restore` or
`accept` from the window. If somebody edits the file on the server while the card is shown, the card
does not change: the receiver refuses the delivery and the edit stays.

## After a crash

| System | Turned off | Not covered |
| --- | --- | --- |
| macOS | The core file: its size limit is 0 and cannot be raised again | The crash report of the system, with the stacks of calls and the registers |
| Windows | The error report for an ordinary crash, and the heap in any report | A report about an abort that skips the settings of the process, such as one for damaged memory. It can hold parts of the stack |
| Both | | The processes of the browser engine, which hold what the page shows and make reports of their own. A dump that the user, an administrator or the system itself takes. The swap and hibernation files |

The trial of a build reads these settings back and fails without them. No test
crashes the application.

## Checks

Run `bash ci/linux`: the checks of the workspace, then the tests of the page (Node 20.11
or later, `CHROME` names the browser). On Linux the shell is audited and not compiled.
To look at the page, start the dev server with an empty directory and open the
address that it prints. With `standin` as its second argument the server uses a
codec for tests, which is fast and encrypts nothing. The application does not
contain it. The tests of the page use it, except for the path of the owner, which
runs on a real file.

CI builds the application on macOS and Windows and starts it with `--probe FOLDER`.
The window then walks through its own page with invented data in that folder, and
`probe-report.json` in the archive says what it saw and how long each step took. It
fails unless the file is KDBX 4 without the texts of the walk in the open, or if a phrase is in
any file of that folder.

At its end the walk makes a copy, checks it, changes the phrase and makes another copy. Then
`--probe-copy FOLDER` starts the application on a clean folder with nothing but that last copy:
it has to open with the new phrase only and to hold the same records, field by field
(`probe-copy-report.json`).

In the middle of the walk [another program](./tests/another.rs) changes the file, then
leaves a copy next to it, and the walk takes one version whole and the next one field by
field.

The walk also makes each event happen. On macOS it posts the notification, which
comes back only through the subscription. On Windows it puts the message into the
queue of the window that listens, and the report says whether the system accepted
the two subscriptions. Then CI tries [the update](./ci/update): version 0.0.1 finds 0.0.2 on a server of the same
computer, with a key made for this run, and by one press of the button it is replaced and
opens with the new number ([update-walk.js](./tests/update-walk.js)). `update-report.json`
says what the new version saw. **Not tested:** real sleep, a really locked screen and a real
switch of the user. The owner tries them by [README.ru.md](./README.ru.md).

The page tests run the real command of an agent and the real relay on Linux, with a script in place
of `ssh` and nothing in place of the launcher: the development server only notes what a program
would get. A call of an API is made by the real launcher to
[a test server](../launcher/ci/server.py), and only its certificate is named to it. CI on macOS tries the whole way with `--probe-agents FOLDER` ([ci/agents](./ci/agents)):
a request comes through a real sshd into the finished application, [a script](./tests/agents-walk.js)
allows it in the window, the launcher starts the program, and the agent sees the result. Then the
same with an API on that computer, whose certificate is among those of the system for this run, and
with a delivery of settings. The receiver needs Linux, so [a script](./tests/receiver.py) answers there in its place,
and the script connects it by the buttons of the window and by the command that the window shows.
`agents-report.json` has what the window showed. That server is the same Mac, so the command is a
build for macOS that is put there beforehand. **Not tested:** the installation from the finished
application on a Linux server. The page tests install through the same window on Linux.

[ci/delivery](./ci/delivery) tries a delivery as a whole on a clean Ubuntu, without the window: the command of the
agent asks over the sshd of the system, the logic of the window shows the plan and sends, the receiver was
installed as root by the command for the owner, and a service of systemd reads the new values.

## Licenses

GPL-3.0-only. Two more licenses are accepted for this workspace alone, both for
unmodified crates from crates.io:

| License | Crates |
| --- | --- |
| MPL-2.0 | `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`, `option-ext` |
| BSL-1.0 | `clipboard-win`, `error-code` |
