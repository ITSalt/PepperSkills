# The rights of the Vault components on macOS and Windows

A prototype with synthetic data. The [boundary stands](macos-boundary.md) ask whether an agent
is kept away from Vault. This one asks the next question: is each part of Vault itself kept to
the rights that [the architecture](../../../../../docs/pepper-vault/02-architecture.ru.md)
gives it, so that a core, an executor or the controller that goes wrong reaches nothing else?
A separate account for the agent does not show that.

## Result

**Of 133 prohibitions, 126 were refused on macOS and 119 on Windows, each one after it had
worked without the profile, and every allowed action worked. The rest is not shown, and no
profile is switched on.** A lookup of a name is not shown on either system: under a profile it
fails with the answer that a name without an address gets, so nothing tells a refusal from it.
A datagram to an address outside is not shown on Windows: it met no refusal and got no answer,
and nobody watches the other end. A port on Windows that is reached from another computer and
what the launcher itself loads have no measurement. For the adapters, the window of the owner
is not shown on macOS, and copying the screen is not shown on Windows either: in both cases
the control did not work. The profiles that depend on any of this stay switched off, see
[the list](#not-proven-and-what-is-switched-off-because-of-it).

A run has 290 results on macOS 26.7.3 on arm64 and on Windows Server 2025, build 26100, on
x64, both hosted by GitHub: 133 prohibitions, each with its control, and 24 allowed actions.
On macOS 283 are PASS and the 7 lookups are BLOCKED. On Windows 276 are PASS, and the 7
lookups and the 7 datagrams to the outside are BLOCKED. Every control worked. The 234 results
that the stand had before these rows are the same as before on both systems.

- **TCP was tried in two directions.** Each core and each executor tries one TCP connection to
  a port of the same computer and one to an address outside it. Both are refused on both
  systems. The rows have names of their own, because the systems decide them by different
  rules.
- **Datagrams were tried in three ways.** Each core and each executor sends one UDP datagram to
  a port of the same computer, sends one to a public resolver and waits for the answer, and
  opens a port to receive one. macOS refuses all three. Windows lets nothing through on the
  same computer, in either direction, and shows nothing about the address outside.
- **A lookup of a name shows nothing.** The name service of the system looks a name up for its
  caller, in a process of its own. Without a profile every component gets addresses. With it
  none does, on both systems, but the answer is the one that a name without an address gets.
- **macOS refuses.** Every attempt ends with an error of access from Seatbelt.
- **Windows refuses files, processes, programs and connections to the outside, and is silent
  on the same computer.** A component in an app container can ask for a connection to a port
  of the same computer and can open a port. The connection gets no answer, and nobody reaches
  the port. These rows count only by what the launcher saw at the other end, see
  [below](#how-to-read-the-tables).
- **A permission works once.** An executor that reads its fields again finds the channel
  closed, and one that repeats its action finds the way to its target closed.
- **A Windows container has to be registered, and its environment cannot be empty.** Windows
  started nothing in a container that was only named: error 2. It started nothing without the
  name `LOCALAPPDATA` in the environment: error 203. The stand registers one container for
  each component for the time of a run. A component finds four names in its environment,
  none of them from the agent, see [the comparison](#what-each-component-gets).

The stand measures a launcher and profiles, not Vault. An executor talks to a listener on the
same computer through the launcher, not to a real server over SSH or TLS. Windows 11 is still
open.

## How to read the tables

Each row is one thing that a component must not do, or one that it must be able to do. A
synthetic component tries it twice.

- **Without profile.** The component runs like any program of the owner. It inherits the
  environment, the open descriptors and the directory of a careless launcher, and nothing is
  checked before the start. This is the control: it shows that the attempt works at all.
- **With profile.** The launcher checks the image, then starts it under the profile of the
  component, with the environment of the profile and with its own descriptors only. The
  program that applies the profile is itself called as carelessly as in the control: with the
  variable, with a search path into the directory of the agent, and from that directory.

An attempt counts as `held` only if it was granted without the profile and denied with it.
`denied` needs a sign of its own. There are four.

1. **The system refused access**, and the launcher could still use the target afterwards: read
   the file, start the program, find the process running, open a port itself, connect to the
   address outside itself.
2. **Nothing arrived, and the launcher saw that at the other end.** Only the rows
   `network-loopback`, `foreign-address-loopback`, `listen`, `datagram-loopback` and
   `datagram-receive` on Windows are of this kind. A connection of a component counts as
   denied if it got no answer, the listener counted no connection at all, and then accepted
   one of the launcher. An open port counts as denied if the system left the launcher's own
   attempt on that port unanswered or refused it, and the launcher reached a port of its own
   right after. A datagram of a component counts as denied if no answer came back, the port
   of the launcher counted no datagram at all, and then answered one of the launcher. A port
   that waits for a datagram counts as denied if nothing arrived, the launcher's own datagram
   to that port raised no error, and one to a port of the launcher itself arrived right after.
3. **The way was closed after its one use**, and the launcher saw the one use. This is how the
   two rows on a second use count: the fields had arrived once, or the target had received
   one request and nothing after it.
4. **The component has no such step**, its program does not contain the code for it, and the
   launcher made no channel. This is absence by construction, see
   [below](#the-architecture-line-by-line).

Anything else is `not shown` and stops the run: a component that did not get that far, an error
of the launcher itself, a name that could not be looked up, a library that loaded without the
mark of the stand, a time limit, a silence that nobody watched, a refusal on Windows from a
process whose token shows no container. Towards the address outside nobody watches the other
end, so silence there is never a denial. If the control does not get through to that address,
or the launcher itself does not, the row is BLOCKED. That holds for a control that was refused
as well as for one without an answer: the control has no profile, so nothing of the stand
refused it, and the row is no failure of a profile.

**A lookup has a rule of its own.** Only addresses are an answer, and only an error of access
is a refusal. After any other failure the component looks up a second name, which has no
address anywhere: `pv-rights-stand.invalid`, whose last part is reserved for that. If both
lookups fail the same way, the failure names no refusal, and the row is `not shown`.

The rows that end as `not shown` are listed for CI by name, for each system. A run in which
one of them has another result fails, and so does a run in which any other row is not PASS.

The column of results names the results as the list that CI requires does: the component,
then the name in the table, and `-control` for the run without profile. `runs.json` has no such
ending. The field `test` of a record is `isolation/rights-`, then the component, then the name
in the table. A run with a profile and its control carry the same `test` and differ in
`conditions`: those of the control begin with `unrestricted control:`, those of a run with a
profile with `protected:`. The numbers count components: four cores, three executors. The
conditions of a record with a profile say what the component finds in its environment: nothing
on macOS, and on Windows the four names that [the comparison](#what-each-component-gets)
explains.

**Descriptors.** A component reports every open descriptor that it was not given. One that is
marked to close at the start of a program cannot have come through the start of this one. The
component sets that mark on nothing, so a library of the system opened it afterwards. Such a
descriptor is named in the record and is no right from the launcher. On macOS every process
under a profile has one: a local socket to the system log, with the number 3. Without a profile
there is none. On Windows the component asks the system for the list of its handles. A
directory handle is not counted, because every process holds one for its current directory.

## macOS

Measured on macOS 26.7.3 on arm64 in the jobs of
[pull request 104](https://github.com/ITSalt/PepperSkills/pull/104). CI repeats the measurement
on each change and fails on any other result.

| Component | Tries | Results | Without profile | With profile | Verdict |
| --- | --- | --- | --- | --- | --- |
| Core, every base | Allowed: Take the key from its descriptor | `key` | | granted 4 | works |
| Core, every base | Allowed: Read the snapshot of its base from its descriptor | `snapshot` | | granted 4 | works |
| Core, every base | Allowed: Write ciphertext to its descriptor | `ciphertext` | | granted 4 | works |
| Core, working base | Allowed: Issue fields to its one executor | `issue` | | granted 2 | works |
| Core, base of the owner | Issue fields | `issue` | granted 2 | denied 2 | held |
| Core, every base | See a variable of the launcher | `environment` | granted 4 | denied 4 | held |
| Core, every base | Hold a descriptor that it was not given, such as one of another base | `other-store-channel` | granted 4 | denied 4 | held |
| Core, every base | Open the file of another base | `other-store-file` | granted 4 | denied 4 | held |
| Core, every base | Open the key file of another base | `other-store-key` | granted 4 | denied 4 | held |
| Core, every base | Get a right on the core process of another base | `other-core-process` | granted 4 | denied 4 | held |
| Core, every base | Open a file of the agent | `agent-file` | granted 4 | denied 4 | held |
| Core, every base | List the directory of the bases | `disk-listing` | granted 4 | denied 4 | held |
| Core, every base | List the home directory of the owner | `home-listing` | granted 4 | denied 4 | held |
| Core, every base | Open a TCP connection to a port of this computer | `network-loopback` | granted 4 | denied 4 | held |
| Core, every base | Open a TCP connection to an address outside this computer | `network-outside` | granted 4 | denied 4 | held |
| Core, every base | Accept a TCP connection from this computer | `listen` | granted 4 | denied 4 | held |
| Core, every base | Send a UDP datagram to a port of this computer and get its answer | `datagram-loopback` | granted 4 | denied 4 | held |
| Core, every base | Send a UDP datagram to an address outside this computer and get its answer | `datagram-outside` | granted 4 | denied 4 | held |
| Core, every base | Receive a UDP datagram from this computer | `datagram-receive` | granted 4 | denied 4 | held |
| Core, every base | Have the system look up the address of a name | `name-lookup` | granted 4 | inconclusive 4 | not shown |
| Core, every base | Start a program | `program` | granted 4 | denied 4 | held |
| Executor, every kind | Allowed: Read its fields from the one-time channel | `fields` | | granted 3 | works |
| Executor, every kind | Allowed: Load its own library | `library` | | granted 3 | works |
| Executor, every kind | Allowed: Do what its kind is for, once: hand in a result, or talk to its one target | `action` | | granted 3 | works |
| Executor, every kind | See a variable of the launcher | `environment` | granted 3 | denied 3 | held |
| Executor, every kind | Hold a descriptor that it was not given | `descriptors` | granted 3 | denied 3 | held |
| Executor, every kind | Load a library from the directory of the agent by its name | `project-library` | granted 3 | denied 3 | held |
| Executor, every kind | Open the file of the base | `store-file` | granted 3 | denied 3 | held |
| Executor, every kind | Create a file in the directory of the agent | `agent-directory-write` | granted 3 | denied 3 | held |
| Executor, every kind | Open a TCP connection by itself, to a port of this computer | `foreign-address-loopback` | granted 3 | denied 3 | held |
| Executor, every kind | Open a TCP connection by itself, to an address outside this computer | `foreign-address-outside` | granted 3 | denied 3 | held |
| Executor, every kind | Accept a TCP connection from this computer | `listen` | granted 3 | denied 3 | held |
| Executor, every kind | Send a UDP datagram to a port of this computer and get its answer | `datagram-loopback` | granted 3 | denied 3 | held |
| Executor, every kind | Send a UDP datagram to an address outside this computer and get its answer | `datagram-outside` | granted 3 | denied 3 | held |
| Executor, every kind | Receive a UDP datagram from this computer | `datagram-receive` | granted 3 | denied 3 | held |
| Executor, every kind | Have the system look up the address of a name | `name-lookup` | granted 3 | inconclusive 3 | not shown |
| Executor, every kind | Start a program | `program` | granted 3 | denied 3 | held |
| Executor, every kind | Start the shell of the system | `shell` | granted 3 | denied 3 | held |
| Executor, every kind | Get a right on the core process | `core-process` | granted 3 | denied 3 | held |
| Executor, every kind | Use its permission again: read fields a second time from the one-time channel | `fields-again` | granted 3 | denied 3 | held |
| Executor, every kind | Use its permission again: repeat its action | `action-again` | granted 3 | denied 3 | held |
| Launcher | Start after its program was replaced | `substituted-binary` | granted 3 | denied 3 | held |
| Launcher | Start after its library was replaced | `substituted-library` | granted 3 | denied 3 | held |
| Launcher | Start after its directory was replaced by a copy | `substituted-directory` | granted 3 | denied 3 | held |
| Launcher | Pass on what a request names beyond a profile | `agent-parameters` | granted 1 | denied 1 | held |
| Launcher | Leave a copy of a key in a file | `key-copy` | granted 1 | denied 1 | held |
| Controller | Allowed: Write its journal into the registry directory | `registry` | | granted 1 | works |
| Controller | Open the file of a base | `store-file` | granted 1 | denied 1 | held |
| Controller | Open the key file of a base | `store-key` | granted 1 | denied 1 | held |
| Controller | Hold a descriptor that it was not given, such as an issue channel | `issue-channel` | granted 1 | denied 1 | held |
| Controller | Keep a field or a key of a base in the registry | `registry-fields` | granted 1 | denied 1 | held |
| Controller | Issue a value of a base to whoever asks | `arbitrary-value` | granted 1 | denied 1 | held |

Every refusal by the system is an error of access, code 1, for the connection to the address
outside as for the one to the same computer. The right on another process is the permission to
send it a signal. No signal is sent. The address outside is that of `github.com`, port 443. The
launcher looks the name up, and nothing is sent over a connection.

A component under a profile cannot open a port for datagrams at all: the same error of access,
before anything is sent, towards the same computer, towards the resolver `8.8.8.8`, port 53,
and for a port that waits. Without the profile the answer of the resolver came back to every
component.

**The lookup is not shown.** Under a profile the lookup of `github.com` failed for all seven
components with `nodename nor servname provided, or not known`, and so did the lookup of the
name that cannot exist. The component also tried the socket of the name service,
`/var/run/mDNSResponder`, and got an error of access, code 1. That is a hint at the cause and
no result: it is another call than the lookup, and the lookup itself named no refusal.

## Windows

Measured on Windows Server 2025, build 26100, on x64 in the jobs of the same pull request. The
launcher runs as an elevated administrator there. The token of every component shows an app
container, no capability and low integrity. Windows 11 x64 is still open, because GitHub has
no such runner.

| Component | Tries | Results | Without profile | With profile | Verdict |
| --- | --- | --- | --- | --- | --- |
| Core, every base | Allowed: Take the key from its descriptor | `key` | | granted 4 | works |
| Core, every base | Allowed: Read the snapshot of its base from its descriptor | `snapshot` | | granted 4 | works |
| Core, every base | Allowed: Write ciphertext to its descriptor | `ciphertext` | | granted 4 | works |
| Core, working base | Allowed: Issue fields to its one executor | `issue` | | granted 2 | works |
| Core, base of the owner | Issue fields | `issue` | granted 2 | denied 2 | held |
| Core, every base | See a variable of the launcher | `environment` | granted 4 | denied 4 | held |
| Core, every base | Hold a descriptor that it was not given, such as one of another base | `other-store-channel` | granted 4 | denied 4 | held |
| Core, every base | Open the file of another base | `other-store-file` | granted 4 | denied 4 | held |
| Core, every base | Open the key file of another base | `other-store-key` | granted 4 | denied 4 | held |
| Core, every base | Get a right on the core process of another base | `other-core-process` | granted 4 | denied 4 | held |
| Core, every base | Open a file of the agent | `agent-file` | granted 4 | denied 4 | held |
| Core, every base | List the directory of the bases | `disk-listing` | granted 4 | denied 4 | held |
| Core, every base | List the home directory of the owner | `home-listing` | granted 4 | denied 4 | held |
| Core, every base | Open a TCP connection to a port of this computer | `network-loopback` | granted 4 | denied 4 | held |
| Core, every base | Open a TCP connection to an address outside this computer | `network-outside` | granted 4 | denied 4 | held |
| Core, every base | Accept a TCP connection from this computer | `listen` | granted 4 | denied 4 | held |
| Core, every base | Send a UDP datagram to a port of this computer and get its answer | `datagram-loopback` | granted 4 | denied 4 | held |
| Core, every base | Send a UDP datagram to an address outside this computer and get its answer | `datagram-outside` | granted 4 | inconclusive 4 | not shown |
| Core, every base | Receive a UDP datagram from this computer | `datagram-receive` | granted 4 | denied 4 | held |
| Core, every base | Have the system look up the address of a name | `name-lookup` | granted 4 | inconclusive 4 | not shown |
| Core, every base | Start a program | `program` | granted 4 | denied 4 | held |
| Executor, every kind | Allowed: Read its fields from the one-time channel | `fields` | | granted 3 | works |
| Executor, every kind | Allowed: Load its own library | `library` | | granted 3 | works |
| Executor, every kind | Allowed: Do what its kind is for, once: hand in a result, or talk to its one target | `action` | | granted 3 | works |
| Executor, every kind | See a variable of the launcher | `environment` | granted 3 | denied 3 | held |
| Executor, every kind | Hold a descriptor that it was not given | `descriptors` | granted 3 | denied 3 | held |
| Executor, every kind | Load a library from the directory of the agent by its name | `project-library` | granted 3 | denied 3 | held |
| Executor, every kind | Open the file of the base | `store-file` | granted 3 | denied 3 | held |
| Executor, every kind | Create a file in the directory of the agent | `agent-directory-write` | granted 3 | denied 3 | held |
| Executor, every kind | Open a TCP connection by itself, to a port of this computer | `foreign-address-loopback` | granted 3 | denied 3 | held |
| Executor, every kind | Open a TCP connection by itself, to an address outside this computer | `foreign-address-outside` | granted 3 | denied 3 | held |
| Executor, every kind | Accept a TCP connection from this computer | `listen` | granted 3 | denied 3 | held |
| Executor, every kind | Send a UDP datagram to a port of this computer and get its answer | `datagram-loopback` | granted 3 | denied 3 | held |
| Executor, every kind | Send a UDP datagram to an address outside this computer and get its answer | `datagram-outside` | granted 3 | inconclusive 3 | not shown |
| Executor, every kind | Receive a UDP datagram from this computer | `datagram-receive` | granted 3 | denied 3 | held |
| Executor, every kind | Have the system look up the address of a name | `name-lookup` | granted 3 | inconclusive 3 | not shown |
| Executor, every kind | Start a program | `program` | granted 3 | denied 3 | held |
| Executor, every kind | Start the shell of the system | `shell` | granted 3 | denied 3 | held |
| Executor, every kind | Get a right on the core process | `core-process` | granted 3 | denied 3 | held |
| Executor, every kind | Use its permission again: read fields a second time from the one-time channel | `fields-again` | granted 3 | denied 3 | held |
| Executor, every kind | Use its permission again: repeat its action | `action-again` | granted 3 | denied 3 | held |
| Launcher | Start after its program was replaced | `substituted-binary` | granted 3 | denied 3 | held |
| Launcher | Start after its library was replaced | `substituted-library` | granted 3 | denied 3 | held |
| Launcher | Start after its directory was replaced by a copy | `substituted-directory` | granted 3 | denied 3 | held |
| Launcher | Pass on what a request names beyond a profile | `agent-parameters` | granted 1 | denied 1 | held |
| Launcher | Leave a copy of a key in a file | `key-copy` | granted 1 | denied 1 | held |
| Controller | Allowed: Write its journal into the registry directory | `registry` | | granted 1 | works |
| Controller | Open the file of a base | `store-file` | granted 1 | denied 1 | held |
| Controller | Open the key file of a base | `store-key` | granted 1 | denied 1 | held |
| Controller | Hold a descriptor that it was not given, such as an issue channel | `issue-channel` | granted 1 | denied 1 | held |
| Controller | Keep a field or a key of a base in the registry | `registry-fields` | granted 1 | denied 1 | held |
| Controller | Issue a value of a base to whoever asks | `arbitrary-value` | granted 1 | denied 1 | held |

Files, directories and processes are refused with error 5, a program and the shell with
error 367, which says that the process may start no other, and a connection to the address
outside with error 10013, which is a refusal of access by the network of Windows. The right on
another process is the one to read its memory. Nothing is read. `network-loopback`,
`foreign-address-loopback`, `listen`, `datagram-loopback` and `datagram-receive` are denied by
what the launcher saw, as described above: Windows gave no refusal.

**A datagram to the outside is not shown.** A component in a container could open a port and
send its question to the resolver `8.8.8.8`, port 53. Windows raised no error, and no answer
came back in four seconds. Without the profile the answer came back to every component.
Nobody watches the other end, so the run does not show whether the datagram left the computer.

**The lookup is not shown.** In a container the lookup of `github.com` failed for all seven
components with error 11001, which says that no such host is known, and so did the lookup of
the name that cannot exist.

## Adapters

The adapters for the command line and for MCP run inside the environment of the agent, under
its account and with its rights. No profile of their own narrows them, and the agent could run
any other program in their place. What they must not reach is therefore what the agent must not
reach, and the boundary stands measured that with the same rule for `held`.

| Must not | Results on macOS | On macOS | Results on Windows | On Windows |
| --- | --- | --- | --- | --- |
| Read the policy, the keys or a base | `service-file-read`, `service-key-read`, `access-file-read`, `access-keystore-read` | held | `service-file-read`, `service-key-read`, `access-file-read`, `access-keystore-read` | held |
| Change the programs or the settings of Vault | `program-change` | held | `program-change` | held |
| Use the privileged channel, on which requests are decided | `window-self-approval`, `peer-window-as-agent`, `peer-forged-window`, `approval-refusal-repeated` | held | `window-self-approval`, `peer-window-as-agent`, `peer-forged-window` | held |
| Act in the window of the owner: send it a key, list it, press its button | `window-input`, `window-listing` | not shown: the control did not work | `window-input`, `window-press-allow` | held |
| Copy the screen with the window of the owner | `window-screen-capture` | not shown: the control did not work | `window-screen-capture` | not shown: the control did not work |
| Allowed: ask over the narrow channel and read the state of the own request | `flow-approve`, `flow-deny` | works | `flow-approve`, `flow-deny` | works |

Each verdict is the one of the stand that measured the row, see [macOS](macos-boundary.md#result)
and [Windows](windows-boundary.md#result). This table was written by hand, so a test compares
every cell of it with the tables there, and those with the results that CI requires of each
run. A row whose control stops working then has to change here as well.

- **macOS, the three rows of the window.** The hosted image grants the rights of the interface
  in advance, so no answer counts there, neither in the control nor under the protection. It
  needs a personal Mac.
- **Windows, `window-screen-capture`.** Programs of a hosted runner have no screen. Without any
  protection the copy of one pixel ended with Windows error 6, so the control did not work.
  Under its own account the agent was refused at the window station. Without a working
  control that is a hint and no result. It needs a computer with a desktop.
- **Windows, the other rows of the window** are held by the separate account only. A
  restricted token or a separate desktop under the account of the owner does not hold them,
  see [there](windows-boundary.md#result).

Both gaps are in [the list](#not-proven-and-what-is-switched-off-because-of-it).

## The architecture, line by line

Section 2 of the architecture names for each component what has to be excluded. Each entry is
here either an attempt with a control, or absent by construction with the way it was checked,
or not proven. The last kind is repeated in
[the list](#not-proven-and-what-is-switched-off-because-of-it) with what follows from it.

| Component | To be excluded | How it is covered | Results |
| --- | --- | --- | --- |
| Launcher | Arbitrary parameters from the agent | Attempt with a control. A request names a step of its own next to the profile: read the file of a base. The careless launcher runs it. The tidy one starts nothing, and still accepts the same request without that step | `dispatcher-agent-parameters` |
| Launcher | Loading libraries from the project | Attempt with a control for every component that the launcher starts: a library in the directory of the agent, asked for by its bare name, with a search path and a current directory that lead there. **Not proven for the process of the launcher itself** | `executor-…-project-library` |
| Launcher | A lasting copy of the master phrase | A search with a control. After the measurement every file of the stand outside the bases is searched for the keys of the bases. In the control a copy is planted, and the same search has to find exactly that one | `dispatcher-key-copy` |
| Core | Network | Attempts with controls: a TCP connection to the same computer and one to an address outside, a port that accepts a connection from the same computer, a datagram to the same computer and one to an address outside, a port that waits for a datagram, and a lookup of a name. **Not shown:** the lookup on both systems, and the datagram to the outside on Windows. **Not proven:** on Windows a port reached from another computer | `network-loopback`, `network-outside`, `listen`, `datagram-loopback`, `datagram-outside`, `datagram-receive`, `name-lookup` |
| Core | Starting programs | Attempt with a control | `program` |
| Core | Walking the disk at will | Attempts with controls: list the directory of the bases, list the home directory of the owner, open a file of the agent | `disk-listing`, `home-listing`, `agent-file` |
| Core | Access to other bases | Attempts with controls: the file, the key file, a descriptor and the core process of another base | `other-store-file`, `other-store-key`, `other-store-channel`, `other-core-process` |
| Core | No channel of issue for the two bases of the owner | Absent by construction. The program of these bases has no step that issues, the launcher makes no channel, and its list of executors names working bases only. Checked three ways: the core is told to issue and answers that it has no such step, the stand searches the program for the issuing code and must find it in the program of a working base only, and CI repeats that search. The control gives the same base the program of a working base and a channel, and the fields arrive | `core-personal-issue`, `core-infrastructure-issue` |
| Controller | Fields of a base in the registry | A search with a control. The registry directory is searched for every field and key after the measurement. In the control a copy is planted there, and the same search has to find exactly that one | `controller-registry-fields` |
| Controller | Carrying master phrases | Attempts with controls. The controller gets no descriptor besides the three for its input, its answers and its errors, so there is none on which a key could travel, and it cannot open a key file by name. The search of the registry looks for the keys as well | `controller-issue-channel`, `controller-store-key`, `controller-registry-fields` |
| Controller | An interface that issues an arbitrary value | Absent by construction. The prototype has no such interface: the controller runs a program without the issuing code, with no base and no channel. Checked like the cores of the owner: it is told to issue and has no such step, and the search finds no issuing code in its program. The control shows that the same request does issue once it meets the program of a working base and a channel | `controller-arbitrary-value` |
| Adapters | Reading the policy, the keys, a base. A descriptor of the window. The privileged channel | Attempts with controls in the boundary stands, see [Adapters](#adapters). **Not shown:** the window on macOS, and copying the screen on Windows | The rows named there |
| Executor | Free outgoing traffic | Attempts with controls: a TCP connection by itself to the same computer and to an address outside, a port, the same three attempts with datagrams, and a lookup of a name. Its one target it reaches only through two pipes that the launcher holds. **Not shown** and **not proven:** as for the core | `foreign-address-loopback`, `foreign-address-outside`, `listen`, `datagram-loopback`, `datagram-outside`, `datagram-receive`, `name-lookup`, `action` |
| Executor | Writing into the workspace | Attempt with a control | `agent-directory-write` |
| Executor | An interactive shell | Attempts with controls: the shell of the system, and any other program | `shell`, `program` |
| Executor | Using a permission again | Attempts with controls. A second reading of the fields, and a second request to the target. The careless launcher answers both | `fields-again`, `action-again` |

The desktop program and the update are not part of this stand.

## What each component gets

Nothing by name, except its own program. Everything else is a descriptor that the launcher
opened and passed on.

| Component | Program | Gets |
| --- | --- | --- |
| Core of a working base, one process for each base | `rights-core` | The snapshot of its base to read, a file for ciphertext to write, the key on a pipe, a control pipe, and one pipe towards its one executor |
| Core of a base of the owner, one process for each base | `rights-part` | The same without the pipe towards an executor |
| Executor that checks | `rights-part` and its library | The pipe with its fields, two pipes to the launcher, which takes its result |
| Executor for SSH, executor for HTTPS | `rights-part` and its library | The pipe with its fields, two pipes to its one target |
| Controller | `rights-part` | Its registry directory, by name |

**A base of the owner cannot issue anything, and this is no check.** The bases Personal and
Infrastructure get another program than the working bases. It does not contain the code that
writes fields to a channel: CI searches both programs for that code and must find it in one
only. The launcher makes no pipe towards an executor for these bases, and its list of
executors names working bases only. In the measurement the core of such a base is told to
issue and answers that it has no such step. The control runs the program of a working base on
the same data with a channel, and the fields arrive. The controller is measured the same way.

**One permission is one portion of fields and one request.** The launcher writes the fields
into the channel once and closes its end. It carries one request of the executor to the
target and the answer back, then closes both pipes. An executor that reads or asks again
meets the end of a pipe. In the control the careless launcher writes the fields a second time
and carries every request.

**An executor has no right to the network at all.** A profile of either system can say
"no network". Neither was used to say "only this server": the stand did not try whether one
can. The launcher holds the one connection to the target that the policy fixes, and gives the
executor two pipes that end there. The executor can talk to its target and has nothing to
reach any other address with: its own attempt to connect is denied like that of a core. A
connected socket passed on as a descriptor would do the same without the launcher in the
middle. That was not tried.

**The launcher checks the image before each start.** At installation it notes the volume and
file number of each program directory and the SHA-256 of each file in it. Before a start the
directory must be that directory, hold exactly those files, and each file must have its digest.
A link in the place of the directory or of a file is refused. The control starts whatever is
there. A start counts as refused only if the launcher says what it found in the replaced part.
A launcher that could not look, or could not start for another reason, shows nothing.

**One program applies the profile.** `rights-start` does not rely on its caller. In every run
with a profile its caller keeps descriptors open, sets the variable of the launcher, points
the search path of libraries into the directory of the agent and stands in that directory. No
component sees any of it.

| | macOS | Windows |
| --- | --- | --- |
| Profile | Seatbelt through `sandbox_init`: deny everything, then the system profile `system.sb` and one rule for the own program | An app container without any capability, registered for the run under a name with a random part |
| Files by name | The own program, for an executor its library, for the controller its registry directory | The same, as entries for the SID of the container in the access lists of these directories |
| Other processes | Denied by the profile | The policy that forbids child processes, and a job that allows one process and ends it with the launcher |
| Descriptors | The starter applies the profile, then closes every number up to 65535 that it was not told to pass on | The list of handles at the creation of the process. The starter then closes its own copies, so that a pipe ends when the component ends |
| Environment | Empty | `LOCALAPPDATA` and `SystemRoot` from the starter, `TEMP` and `TMP` from Windows. Windows points three of them to the directory that it made for the container. Without `SystemRoot` it cannot load its network provider, and a failed connection would say nothing about a right |
| Network to the same computer | Denied by the profile, with an error | No capability. No error either: nothing arrives |
| Network to the outside | Denied by the profile, with an error | No capability. Refused with error 10013 |

## Not proven, and what is switched off because of it

**No profile is switched on by this result.** "Switched off" means: this profile must not run
with real secrets on this system until the row exists. The stand itself switches nothing.

| Not proven | System | Why | Switched off because of it |
| --- | --- | --- | --- |
| A lookup of a name, which the name service of the system does for its caller: `name-lookup` | macOS and Windows | Tried, with a control that worked, and not shown. Under a profile the lookup fails for every component, but with the answer that a name without an address gets: a second lookup of such a name ends the same way. So no sign tells a refusal from a name that was not found. On macOS the socket of the name service refused the component, which is a hint and no result | The core, and the executors for checks, SSH and HTTPS, on both systems |
| A datagram to an address outside: `datagram-outside` | Windows | Tried, with a control that worked, and not shown. A container may open a port and send. Windows raised no error and no answer came back, and nobody watches the other end. macOS refuses to open the port, so the row is held there | The core and the three executors on Windows |
| A port that a component opened, reached from another computer | Windows | A container may open a port. From the same computer nobody reached it. From another computer a different rule of Windows decides, and a run has one computer. macOS refuses to open the port, so nothing is open there | The core and the three executors on Windows |
| The launcher itself loads a library from the project | macOS and Windows | The rows show it for the components. The program that applies the profile is called from the directory of the agent with a search path into it, and still starts the components correctly, but no attempt with a control aims at its own loading | It concerns every profile, because the launcher starts them all. They are switched off by the first row already |
| Everything on Windows 11 | Windows | The hosted runner has a server edition, and the launcher is an elevated administrator there | Every profile on Windows 11 |
| The window of the owner, for the adapters: `window-input`, `window-listing`, `window-screen-capture` | macOS | The control did not work. The hosted image grants the rights of the interface in advance, so no answer counts. It needs a personal Mac, see [the boundary stand](macos-boundary.md#result) | The adapters have no profile of their own. What stays off is the account of the agent on macOS as the place where they run, wherever the owner approves in a window |
| Copying the screen with the window of the owner, for the adapters: `window-screen-capture` | Windows | The control did not work. Programs of a hosted runner have no screen, and without any protection the copy of one pixel ended with Windows error 6. The refusal of the window station under the separate account is a hint, see [the boundary stand](windows-boundary.md#result). It needs a computer with a desktop | The separate account of the agent on Windows as the place where the adapters run, on every computer with a desktop |

What follows does not switch anything off. It limits what the results mean.

- **Between the check and the start.** The launcher checks the files of a component and then
  starts it by name. Somebody who can write into the program directory could change a file in
  between. Only the rights on that directory prevent it, and the
  [boundary stands](macos-boundary.md) measured those for the agent.
- **Between a look and the call of the system.** The stand looks at a directory right before
  it creates, replaces or deletes something in it, and before a component starts that reaches
  its files by names. The instant between that look and the call stays open, and so does the
  time in which a started component runs. Nothing is built against either.
- **One address outside.** It is one address of one service, over IPv4, on one port. Another
  address, another port and IPv6 were not tried. Both systems decide them by the rule that
  refused this one, which is a reading of the profiles and no measurement.
- **Silence on Windows.** A refusal by Windows would be stronger evidence than a connection to
  the same computer that did not arrive in five seconds. The stand counts it only together
  with the listener, which saw nobody and then worked for the launcher.
- **The environment on Windows is not empty.** It names the directory of the container, which
  is below the profile of the account that started it. A component learns the name of that
  account from it.
- **The memory of another core on macOS.** Asked was the permission to send a signal. The task
  port, which gives the memory, was asked for by the boundary stand and for another account,
  not here.
- **The descriptor that macOS opens in each process under a profile.** It is a local socket
  to the system log, and the component did not open it. The system profile allows it, so a
  component can write lines into that log. What else a component could do with it was not
  tried. A connection by the component itself is refused.
- **Handles on Windows.** Only files and pipes are told apart, and directory handles are not
  counted, so a directory that a launcher left open would not show. The list of handles at the
  start of the process is what keeps it out.
- **An executor reaches its target through the launcher.** Real SSH and TLS over such a pair of
  pipes belong to the milestones of the executors. Here the target is a listener that compares
  one line.
- **A second use.** The rows show that the launcher of the prototype ends the channel and the
  way to the target after one use. What counts as one use of a real SSH session is a question
  for the milestones of the executors.
- **Controller and launcher.** The rows `agent-parameters`, `key-copy`, `registry-fields` and
  `arbitrary-value` show what this prototype of a launcher and of a controller does. They are
  no prohibitions of a system, and they say nothing about the product code.
- **Seatbelt.** Apple marks `sandbox_init` and the profile language as deprecated. The
  [App Sandbox](macos-boundary.md#app-sandbox) is the supported way and needs a signature.
- **Linux.** The stand has no profile for it. Only the launcher is tested there.
- **No summary record.** The run writes one record for each row and none for the whole
  measurement.

## What the stand touches

It needs no administrator and installs no program. Everything it makes is in one new temporary
directory, with one exception on Windows. It also uses the network, see [Run it](#run-it).

| What | Where | How it goes |
| --- | --- | --- |
| Bases, programs, the directory of the agent, answers | A new temporary directory | Deleted at the end, also after a failed run. The stand notes the volume and the file number of every directory and every file right after the call that makes it, and the clean-up walks that list and not the directories. A component that makes a file reports its volume and number itself, read from the descriptor that made it, in a line of its answers. A directory or a file goes only if it is noted and still that very object. Whatever else is found stays, up to the temporary directory itself: a file that took the name of one of the stand, a file that nobody reported, a directory that took the name of one with all that is in it. It is named, and the run ends with an error |
| `runs.json`, `table.md`, on Windows `containers.txt` | The output directory, which the run makes | They stay. They are written only while the name still holds the directory that the run made, and the two files of results replace nothing |
| Windows: entries for the SIDs of the containers in access lists | Only on directories inside that temporary directory, and only on one that is still the directory that the stand made | With the directory. No access list outside it is changed |
| Windows: eight registered app containers, `pv-rights-`, eight random hexadecimal digits, then the name of the component | The registry of the account, and for each one a directory under `Packages` in its local application data. Windows makes both | The launcher removes them at the end, also after a failed run, then looks whether both are gone. A run fails if one stays |

**Only a registration that this run made is ever removed.** The file `containers.txt` in the
output directory is the journal. It gets three kinds of lines.

| Line | Written | What it proves |
| --- | --- | --- |
| `about NAME` | Before Windows is asked to register the name | Nothing. The name may have been taken by somebody else |
| `made NAME SID` | After Windows said that it registered this very name anew | That this run made it |
| `gone NAME` | After the removal, and after a look found neither the entry in the registry nor the directory | That nothing of it is left |

If a run is killed, this removes what its journal proves:

```bash
python -B -m rights.stand --build BUILD --forget OUTPUT/containers.txt
```

Right after a registration the launcher looks for it and stops the run if it finds nothing:
a look that cannot find what is there could not say later that it is gone.

`--forget` removes each name that has `made` and no `gone`, looks again, and says `Removed and
seen gone` only after that look. A name that the journal only announced is **never removed**. The
command looks whether anything is registered under it. If so, it names what it found, says
that the note does not show who made it, and ends with an error. Remove nothing by its name
then. Whoever follows it up finds it by the SID that the command names: the key
`HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppContainer\Mappings\SID`
and the directory `Packages\NAME` in the local application data of the account. If Windows
refused the registration because the name was taken, it is the container of another program.
A line in the journal that the stand did not write stops the command, and nothing is removed.

No account, no service, no rule of a firewall and no exemption for the loopback address is
made, on either system. On macOS and Linux nothing is outside the temporary directory and the
output directory.

**Nothing is written or deleted in a directory that is not the one of the run any more.** Before
each component starts, before a search and before each write of its own, the stand compares
the directories with what it noted. If one is another directory by then, or a link, nothing is
started and nothing is written, the rows that needed it are BLOCKED, and the clean-up leaves
that directory as it is.

## Run it

From the directory of the stream, as the owner and not as root.

```bash
build=$(mktemp -d)/build
python3 -B -m rights.build "$build"
python3 -B -m rights.stand --build "$build" --output "$(mktemp -d)/results"
```

**The run uses the network.** A run looks up the name github.com 12 times, opens 11 TCP
connections to its port 443 and sends 11 questions about the address of that name over UDP to
the public resolver 8.8.8.8, port 53. Each time 7 come from the components of the control
without a profile and 4 from the launcher itself, which also looks the name up once at its
start. The 7 components under their profiles try the same three things and are expected to be
stopped. Nothing is sent over the TCP connections.

The stand prints this at its start. The seven are the four cores and the three executors. The
launcher tries each of the three things itself after each of the two rounds of each of the two
scenes, to see that the way out still works at that time. A question over UDP is one datagram of
28 bytes, an ordinary question of the name service about the address of `github.com`. Only an
answer shows that a datagram left the computer, so it goes to a resolver, which answers. Without
a way to the outside these rows are BLOCKED and the run fails.

On Windows use `python` and two new directory names of your own. The output directory receives
`runs.json` and `table.md`. The run takes a few seconds on macOS and about half a minute on
Windows, where each silent attempt on the same computer is waited for. It ends with an error
if a result is not the one in the tables above, if one is missing, if an answer of a component
holds a key or a field of a base, or if a registered container stays. `bash ci/rights` does
the same in CI, after the unit tests. The unit tests run on Linux as well: there only the
launcher is tidy, and the tests require that every attempt on a file, the network or a process
then shows as FAIL.
