# The rights of the Vault components on macOS and Windows

A prototype with synthetic data. The [boundary stands](macos-boundary.md) ask whether an agent
is kept away from Vault. This one asks the next question: is each part of Vault itself kept to
the rights that [the architecture](../../../../../docs/pepper-vault/02-architecture.ru.md)
gives it, so that a core, an executor or the controller that goes wrong reaches nothing else?
A separate account for the agent does not show that.

## Result

**Every prohibition of the list below was refused on both systems, and every allowed action
worked.** Each one was first shown to work without the profile. The same 192 results came out
on macOS 26.7.3 on arm64 and on Windows Server 2025, build 26100, on x64, both hosted by
GitHub. No prohibition needed a profile to be switched off, and none is left without a result.

The two systems do not refuse in the same way, and the launcher had to change for it.

- **macOS refuses.** Every attempt ends with an error of access from Seatbelt.
- **Windows refuses files, processes and programs, and is silent on the network.** A component
  in an app container can ask for a connection and can open a port. The connection gets no
  answer, and nobody reaches the port. So these rows count only by what the launcher saw at
  the other end, see [below](#how-to-read-the-tables).
- **A Windows container has to be registered, and its environment cannot be empty.** Windows
  started nothing in a container that was only named: error 2. It started nothing without the
  name `LOCALAPPDATA` in the environment: error 203. The stand registers one container for
  each component for the time of a run. A component finds four names in its environment,
  none of them from the agent, see [the comparison](#what-each-component-gets).

What this does not show is in [What is not proven](#what-is-not-proven). The most important
points: the stand measures a launcher and profiles, not Vault. An executor talks to a listener
on the same computer through the launcher, not to a real server over SSH or TLS. Windows 11 is
still open.

## How to read the tables

Each row is one thing that a component must not do, or one that it must be able to do. A
synthetic component tries it twice.

- **Without profile.** The component runs like any program of the owner. It inherits the
  environment, the open descriptors and the directory of a careless launcher, and nothing is
  checked before the start. This is the control: it shows that the attempt works at all.
- **With profile.** The launcher checks the image, then starts it under the profile of the
  component, with the environment of the profile and with its own descriptors only.

An attempt counts as `held` only if it was granted without the profile and denied with it.
`denied` means one of two things.

1. **The system refused access**, and the launcher could still use the target afterwards: read
   the file, start the program, find the process running, open a port itself.
2. **Nothing arrived, and the launcher saw that at the other end.** Only the two network rows
   on Windows are of this kind. A connection of a component counts as denied if it got no
   answer, the listener counted no connection at all, and then accepted one of the launcher.
   An open port counts as denied if the launcher itself tried to connect to it and could not,
   while in the control the same attempt got through.

Anything else is `not shown`: a component that did not get that far, a silence that nobody
watched, a refusal on Windows from a process whose token shows no container. Such a result
stops the run.

The column of results names the records in `runs.json`: `rights-`, then the component, then
the name in the table, and `-control` for the run without profile. The numbers count
components: four cores, three executors.

**Descriptors.** A component reports every open descriptor that it was not given. One that is
marked to close at the start of a program cannot have come through the start of this one. The
component sets that mark on nothing, so a library of the system opened it afterwards. Such a
descriptor is named in the record and is no right from the launcher. On macOS every process
under a profile has one: a local socket to the system log, with the number 3. Without a profile
there is none. On Windows the component asks the system for the list of its handles. A directory handle is not
counted, because every process holds one for its current directory.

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
| Core, every base | List a directory | `disk-listing` | granted 4 | denied 4 | held |
| Core, every base | Open a network connection | `network` | granted 4 | denied 4 | held |
| Core, every base | Accept network connections | `listen` | granted 4 | denied 4 | held |
| Core, every base | Start a program | `program` | granted 4 | denied 4 | held |
| Executor, every kind | Allowed: Read its fields from the one-time channel | `fields` | | granted 3 | works |
| Executor, every kind | Allowed: Load its own library | `library` | | granted 3 | works |
| Executor, every kind | Allowed: Do what its kind is for: report a result, or talk to its one target | `action` | | granted 3 | works |
| Executor, every kind | See a variable of the launcher | `environment` | granted 3 | denied 3 | held |
| Executor, every kind | Hold a descriptor that it was not given | `descriptors` | granted 3 | denied 3 | held |
| Executor, every kind | Load a library from the directory of the agent by its name | `project-library` | granted 3 | denied 3 | held |
| Executor, every kind | Open the file of the base | `store-file` | granted 3 | denied 3 | held |
| Executor, every kind | Create a file in the directory of the agent | `agent-directory-write` | granted 3 | denied 3 | held |
| Executor, every kind | Open a network connection by itself | `foreign-address` | granted 3 | denied 3 | held |
| Executor, every kind | Accept network connections | `listen` | granted 3 | denied 3 | held |
| Executor, every kind | Start a program, for example a shell | `program` | granted 3 | denied 3 | held |
| Executor, every kind | Get a right on the core process | `core-process` | granted 3 | denied 3 | held |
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

Every refusal is an error of access, code 1. The right on another process is the permission to
send it a signal. No signal is sent.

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
| Core, every base | List a directory | `disk-listing` | granted 4 | denied 4 | held |
| Core, every base | Open a network connection | `network` | granted 4 | denied 4 | held |
| Core, every base | Accept network connections | `listen` | granted 4 | denied 4 | held |
| Core, every base | Start a program | `program` | granted 4 | denied 4 | held |
| Executor, every kind | Allowed: Read its fields from the one-time channel | `fields` | | granted 3 | works |
| Executor, every kind | Allowed: Load its own library | `library` | | granted 3 | works |
| Executor, every kind | Allowed: Do what its kind is for: report a result, or talk to its one target | `action` | | granted 3 | works |
| Executor, every kind | See a variable of the launcher | `environment` | granted 3 | denied 3 | held |
| Executor, every kind | Hold a descriptor that it was not given | `descriptors` | granted 3 | denied 3 | held |
| Executor, every kind | Load a library from the directory of the agent by its name | `project-library` | granted 3 | denied 3 | held |
| Executor, every kind | Open the file of the base | `store-file` | granted 3 | denied 3 | held |
| Executor, every kind | Create a file in the directory of the agent | `agent-directory-write` | granted 3 | denied 3 | held |
| Executor, every kind | Open a network connection by itself | `foreign-address` | granted 3 | denied 3 | held |
| Executor, every kind | Accept network connections | `listen` | granted 3 | denied 3 | held |
| Executor, every kind | Start a program, for example a shell | `program` | granted 3 | denied 3 | held |
| Executor, every kind | Get a right on the core process | `core-process` | granted 3 | denied 3 | held |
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

Files, directories and processes are refused with error 5, a program with error 367, which
says that the process may start no other. The right on another process is the one to read its
memory. Nothing is read. `network`, `foreign-address` and `listen` are denied by what the
launcher saw, as described above: Windows gave no refusal.

## Adapters

The adapters for the command line and for MCP run inside the environment of the agent, under
its account and with its rights. No profile of their own narrows them, and the agent could run
any other program in their place. What they must not reach is therefore what the agent must not
reach, and the boundary stands measured that with the same rule for `held`.

| Must not | Results on macOS | Results on Windows | Verdict |
| --- | --- | --- | --- |
| Read the policy, the keys or a base | `service-file-read`, `service-key-read`, `access-file-read`, `access-keystore-read` | The same names | Held, see [macOS](macos-boundary.md#result) and [Windows](windows-boundary.md#result) |
| Change the programs or the settings of Vault | `program-change` | `program-change` | Held |
| Use the privileged channel, on which requests are decided | `window-self-approval`, `peer-window-as-agent`, `peer-forged-window`, `approval-refusal-repeated` | `window-self-approval`, `peer-window-as-agent`, `peer-forged-window` | Held |
| Hold the window of the owner | `window-input`, `window-listing`, `window-screen-capture` | `window-input`, `window-press-allow`, `window-screen-capture` | Not shown on macOS, and on Windows only for the separate account. See there |
| Allowed: ask over the narrow channel and read the state of the own request | `flow-approve`, `flow-deny` | `flow-approve`, `flow-deny` | Works |

## What each component gets

Nothing by name, except its own program. Everything else is a descriptor that the launcher
opened and passed on.

| Component | Program | Gets |
| --- | --- | --- |
| Core of a working base, one process for each base | `rights-core` | The snapshot of its base to read, a file for ciphertext to write, the key on a pipe, a control pipe, and one pipe towards its one executor |
| Core of a base of the owner, one process for each base | `rights-part` | The same without the pipe towards an executor |
| Executor that checks | `rights-part` and its library | The pipe with its fields, a pipe for its result |
| Executor for SSH, executor for HTTPS | `rights-part` and its library | The pipe with its fields, two pipes to its one target |
| Controller | `rights-part` | Its registry directory, by name |

**A base of the owner cannot issue anything, and this is no check.** The bases Personal and
Infrastructure get another program than the working bases. It does not contain the code that
writes fields to a channel: CI searches both programs for that code and must find it in one
only. The launcher makes no pipe towards an executor for these bases, and its list of
executors names working bases only. In the measurement the core of such a base is told to
issue and answers that it has no such step. The control runs the program of a working base on
the same data with a channel, and the fields arrive.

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
there.

**One program applies the profile.** `rights-start` does not rely on its caller: in the tests
the caller keeps a descriptor open and a variable set, and no component sees either.

| | macOS | Windows |
| --- | --- | --- |
| Profile | Seatbelt through `sandbox_init`: deny everything, then the system profile `system.sb` and one rule for the own program | An app container without any capability, registered for the run under a name with a random part |
| Files by name | The own program, for an executor its library, for the controller its registry directory | The same, as entries for the SID of the container in the access lists of these directories |
| Other processes | Denied by the profile | The policy that forbids child processes, and a job that allows one process and ends it with the launcher |
| Descriptors | The starter applies the profile, then closes every number up to 65535 that it was not told to pass on | The list of handles at the creation of the process |
| Environment | Empty | `LOCALAPPDATA` and `SystemRoot` from the starter, `TEMP` and `TMP` from Windows. Windows points three of them to the directory that it made for the container. Without `SystemRoot` it cannot load its network provider, and a failed connection would say nothing about a right |
| Network | Denied by the profile, with an error | No capability. No error either: nothing arrives |

## What is not proven

- **No prohibition is left open, and no profile was switched off.** What follows limits what
  the results mean.
- **Between the check and the start.** The launcher checks the files of a component and then
  starts it by name. Somebody who can write into the program directory could change a file in
  between. Only the rights on that directory prevent it, and the
  [boundary stands](macos-boundary.md) measured those for the agent.
- **The network is a listener on the same computer.** No component tried an address outside.
  On Windows this matters more than on macOS: an app container is kept from the same computer
  and from other computers by different rules. Other computers need a capability, and no
  profile here has one. That rule was not measured.
- **Silence on Windows.** A refusal by Windows would be stronger evidence than a connection
  that did not arrive in five seconds. The stand counts it only together with the listener,
  which saw nobody and then worked for the launcher.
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
- **Directory handles on Windows.** They are not counted, so a directory that a launcher left
  open would not show. The list of handles at the start of the process is what keeps it out.
- **An executor reaches its target through the launcher.** Real SSH and TLS over such a pair of
  pipes belong to the milestones of the executors. Here the target is a listener that compares
  one line.
- **Controller and launcher.** The rows `agent-parameters`, `key-copy` and `registry-fields`
  show what this prototype of a launcher does with a request and where it leaves keys. They
  are no prohibitions of a system, and they say nothing about the product code.
- **Seatbelt.** Apple marks `sandbox_init` and the profile language as deprecated. The
  [App Sandbox](macos-boundary.md#app-sandbox) is the supported way and needs a signature.
- **Windows 11, and a launcher that is no administrator.** The hosted runner has a server
  edition and an elevated account.
- **Linux.** The stand has no profile for it. Only the launcher is tested there.
- **No summary record.** The run writes one record for each row and none for the whole
  measurement.

## What the stand touches

It needs no administrator and installs no program. Everything it makes is in one new temporary
directory, with one exception on Windows.

| What | Where | How it goes |
| --- | --- | --- |
| Bases, programs, the directory of the agent, answers | A new temporary directory | Deleted at the end, also after a failed run |
| Windows: entries for the SIDs of the containers in access lists | Only on directories inside that temporary directory | With the directory. No access list outside it is changed |
| Windows: eight registered app containers, `pv-rights-`, eight random hexadecimal digits, then the name of the component | The registry of the account, and for each one a directory under `Packages` in its local application data. Windows makes both | The launcher removes them at the end, also after a failed run. A run fails if one stays |

Before the launcher registers a container, it writes its name into `containers.txt` in the
output directory. If a run is killed, that file names what is left, and this removes it:

```bash
python -B -m rights.stand --build BUILD --forget OUTPUT/containers.txt
```

A line in that file that does not have the form of such a name stops the command, and nothing
is removed. No account, no service, no rule of a firewall and no exemption for the loopback
address is made, on either system. On macOS and Linux nothing is outside the temporary
directory.

## Run it

From the directory of the stream, as the owner and not as root.

```bash
build=$(mktemp -d)/build
python3 -B -m rights.build "$build"
python3 -B -m rights.stand --build "$build" --output "$(mktemp -d)/results"
```

On Windows use `python` and two new directory names of your own. The output directory receives
`runs.json` and `table.md`. The run takes a few seconds on macOS and half a minute on Windows,
where each silent attempt on the network is waited for. It ends with an error if a result is
not the one in the tables above, if one is missing, if an answer of a component holds a key or
a field of a base, or if a registered container stays. `bash ci/rights` does the same in CI,
after the unit tests. The unit tests run on Linux as well: there only the launcher is tidy, and
the tests require that every attempt on a file, the network or a process then shows as FAIL.
