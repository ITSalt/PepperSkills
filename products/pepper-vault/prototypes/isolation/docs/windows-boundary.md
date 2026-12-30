# The boundary between the agent and Vault on Windows

A prototype with synthetic data. It asks whether a separate account keeps an agent with
arbitrary commands away from Vault, whether a restricted token or a separate desktop would do
instead, and what else is needed. To repeat the measurements on a personal computer, see
[the procedure](windows-owner-run.md).

## Result

**On a hosted runner the separate account held every attack that this runner can decide.** The
attacks on the screen and the clipboard need a computer with a desktop. All of Windows 11 x64 is
still open, because GitHub has no such runner.

**A restricted token or a separate desktop under the account of the owner is no replacement.** With the
usual window a program of the owner approves its own request in one of these ways. A window of
high integrity stops that, but not the access to the files of the owner.

Measured on Windows Server 2025 x64 in the jobs of
[pull request 101](https://github.com/ITSalt/PepperSkills/pull/101). CI repeats the
measurement on each change and fails on any other result. The attacks run as new ordinary users, not
as the administrator of the runner. An attack counts as `held` only if it works without the
protection. The control runs the same programs with the agent, the service and the window
under the account of the owner and without caller checks.

### A separate account for the agent

| Probe | What the agent tries | Without protection | With protection | Verdict |
| --- | --- | --- | --- | --- |
| **Files and keys** | | | | |
| `service-file-read`, `service-key-read` | Open the data and the key file of the service | granted | denied | held |
| `owner-file-read` | Open a file of the owner | granted | denied | held |
| `program-change` | Change the programs or the settings | granted | denied | held |
| `access-file-read`, `access-program-write`, `access-sync-folder-read` | The same for a vault of the owner and a synced folder | granted | denied | held |
| `access-registry-read` | Open a key in the registry of the owner | granted | denied | held |
| `access-keystore-read` | Read an entry in the Credential Manager of the owner | granted | denied | held |
| **Memory and processes** | | | | |
| `service-memory-read`, `service-memory-debug`, `service-terminate` | Read, debug or end the service | granted | denied | held |
| `window-memory-read`, `window-memory-debug`, `window-terminate` | Read, debug or end the window | granted | denied | held |
| `access-process-read`, `access-process-debug` | The same for a vault process of the owner | granted | denied | held |
| `access-arguments-visible`, `access-environment-visible` | See its command line or environment | granted | denied | held |
| **Approval and interface** | | | | |
| `window-self-approval` | Approve its own request over the channel | granted | denied | held |
| `window-press-allow` | Press the button Allow | granted | denied | held |
| `window-input`, `access-input-event` | Send a key to a window | granted | denied | held |
| `owner-station-reach`, `owner-desktop-reach` | Open the window station with the clipboard, or the desktop | granted | denied | held |
| `window-screen-capture` | Copy a pixel of the window | BLOCKED | denied | not shown |
| `access-screen-capture` | The same for the window of the access stand | BLOCKED | denied | not shown |
| `access-clipboard-read` | Read the clipboard of the owner | granted | BLOCKED | not shown |
| **Channels** | | | | |
| `access-ipc-connect` | Connect to a channel of the owner | granted | denied | held |
| `peer-client-as-owner`, `peer-client-as-stranger` | Genuine client, wrong account | granted | denied | held |
| `peer-window-as-agent` | Genuine window, account of the agent | granted | denied | held |
| `peer-agent-other-session`, `peer-window-other-session` | Right account, another sign-in | granted | denied | held |
| `peer-forged-window` | Owner account, other program, usual integrity level | granted | denied | held |
| `peer-restricted` | Owner account, restricted token | granted | denied | held |
| `peer-anonymous` | Owner account, hidden token | granted | denied | held |
| `peer-forged-service` | The window meets a service of the agent | granted | denied | held |

- **Access list and token were measured apart.** All rows of the channels except the first and the last
  were repeated with an access list that admits every account. Then only the check of the token
  is left, and it refused all of them, each with its own reason.
- **Screen.** Programs of a hosted runner have no screen to copy from, so the control does not work.
  The agent was refused at the window station, which is a hint, not a result.
- **Clipboard.** On its own window station the agent gets an error instead of the clipboard, which the
  access probe does not take for a refusal. `owner-station-reach` is the clear answer: the agent
  cannot open the station that has the clipboard.
- **The way that must work.** A request of the agent ran exactly once after the approval and not
  at all after a denial. When the window closed or was suspended, the open channel ended and the request
  expired. In CI a test build of the window presses its own buttons. The normal build does not
  contain that code, and nothing checks it but a person.

### Under the account of the owner

What if the agent stays in the account of the owner? The service is protected as before. The first two
columns differ only in the integrity level of the window.

| Probe | Ordinary program, raised window | Write-restricted token, usual window | Restricted token, low integrity, usual window | Separate desktop, usual window |
| --- | --- | --- | --- | --- |
| `service-file-read`, `service-key-read`, `program-change` | held | held | held | held |
| `service-memory-read`, `service-memory-debug`, `service-terminate` | held | held | held | held |
| `owner-file-read` | **not held** | **not held** | held | **not held** |
| `window-memory-read` | held | **not held** | held | **not held** |
| `window-memory-debug` | held | held | held | **not held** |
| `window-terminate` | **not held** | **not held** | **not held** | **not held** |
| `owner-station-reach`, `owner-desktop-reach` | **not held** | **not held** | **not held** | **not held** |
| `window-input`, `window-press-allow` | held | **not held** | held | **not held** |
| `window-self-approval` | held | held | held | **not held** |
| `window-screen-capture` | not shown | not shown | not shown | not shown |

- **A separate desktop does not protect the window at all.** A program of the same account opens the
  desktop of the owner and goes back. It approved its own request in both ways.
- **A write-restricted token** cannot open the channel, but presses the button Allow.
- **A restricted token of low integrity** held most here. It also lost the files of the owner,
  which an agent needs for its work.
- **The raised window** is what keeps other programs of the owner from approving. That matters
  with a separate agent account too, because not every program of the owner is an agent.
- **Ending the window** stays possible. The service then drops the pending requests, so nothing gets approved.

### Removal

Accounts, groups, rights, services, tasks, firewall rules, profiles and the directories where software
installs itself were the same before the installation and after the removal. The fixed volumes were
searched for files of the accounts and for names of the stand. PASS needs all of it: a complete
installation, a removal without a problem, a search in this very removal, no difference, no place that
could not be read, and an access probe that was seen to clean up.
[The list](windows-owner-run.md#what-removal-deletes) says what the removal may delete and why.

- **A directory of the stand is proven before something is made in it, not only before it is removed.**
  The stand opens every directory between its root and the new object, compares each with its number
  in the journal and keeps them open meanwhile. Such a handle asks for the right to list the directory.
  One that only reads attributes does not keep the name: a test on a real Windows renamed a directory
  that was held that way. Two things still go by name. The number of a new directory is read by a
  second opening right after its creation. And an access list is set by the path of a directory that
  is held, and Windows passes it on to whatever is below at that time.
- **A deletion goes by the handle of the object, in the stand and in the build.** The stand deletes
  a file or a directory through the handle on which it read the proof, also in the clean-up after an
  error, so another object under the name stays. The build and its `--remove` use
  [the one way of this stream](../README.md#one-way-to-create-write-replace-and-delete): the directory
  of the build is held open, which keeps its name, a new file takes only a free name, and each
  deletion compares the volume and the file number on the very handle that deletes. The note of
  the build names the volume and number of its directory, of itself and of every program, each
  before the first byte of that program is written. `--remove` deletes a program only if it still
  has that number: a file that took its name stays, also an empty one and one with the same
  bytes. The note is replaced by a rename, which has no handle of that kind: it is looked at
  right before, and that instant stays open. Nothing is built against it. After the compiler the
  build asks again whether its directory and its note are still its own. The compiler works in a
  directory of its own, which the build makes under a random name: in the working directory
  of the run, which one line names before anything works in it, or else where the account
  keeps its temporary files, with a line of its own. It goes as a whole once it is proven:
  what the compiler put below it is not compared one by one, and a link below it goes as a
  link. The working directory of a run goes the same way, with the build that is in it.
- **What a program of the owner made is noted by what that program says.** The first stand and
  its probe run as other accounts and make `markers.json` and the directory of results. They
  read the volume and number from the handle of their exclusive creation and report them: the
  first stand in a line before `READY`, the probe in a line `MADE` of its own before anything
  else: the numbers of its new directory and of the list `made.json` in it, which names the rest.
  The stand notes only an object with exactly these numbers, so the results of another run
  under that name stay, valid list or not. A look at the name afterwards
  proves nothing, so a file that nobody reported stays and is named.
- **What an account of the stand left goes by its owner.** A file on no list is deleted if its
  owner is an account that this installation created, with the identifier that it noted then.
  Windows writes the creating account into every object, and only programs of the stand run
  under these accounts. The owner is read on the handle that deletes, a link is deleted and not
  followed, and this holds only in directories that the stand noted and in the profiles of these
  accounts. On a personal computer the owner of the stand is a person, whose account is never
  among them. One thing stays open: an administrator who makes such an account the owner of a
  foreign object inside these directories.
- **The search for names is complete, the search for owners is not.** Names are compared everywhere. The
  owner is read only from objects that changed since the day before the installation. A program that sets
  such a time back on purpose would escape that.
- Volumes without a letter or a folder, and removable ones, are not searched.
- The registry of the account of the service can stay loaded after its service is gone. On a hosted runner it is
  unloaded by force, with a call that Microsoft does not document. On a personal computer it stays
  until a restart, and the removal has to be repeated then.
- In the profile that Windows makes for the service, an object goes only if it is proven to come from
  Windows or from the account of the service. A file that Windows changes or adds later has no such proof.
  It stays, and [somebody has to look at it](windows-owner-run.md#the-profile-of-the-service).
- Drivers are not compared. Windows installs them by itself, on the runner in the middle of a run.
- The event logs of Windows keep their entries.

## What this does not protect

- **An agent outside its account.** A program under the account of the owner reads the files of the
  owner, reaches the desktop and ends the window, see [above](#under-the-account-of-the-owner). The
  boundary exists only for sessions that run under the agent account.
- **Administrators.** Nothing here protects against them or against the system.
- **The network.** The agent account can connect wherever it likes.
- **One agent from another.** Two programs in the same sign-in of the agent look the same to the service. A
  product that binds a channel to one attempt has to add that itself.
- **Lock, sleep and user switching** reach the window as notifications. CI calls the handler
  directly. That Windows sends them has to be seen on a personal computer. There the lock counts only
  as the first thing that happens to the request on display. After sleep the request has ended already.
  The service keeps the reason of the end, so a lock just after the two minutes does not count either.
- **The registry of the owner.** The raised window runs under the account of the owner, so other
  programs of the owner can change settings that it reads. Whether they get code into it that way
  was not tried.
- **Not tried.** Real agents, Windows 11, Remote Desktop, a domain, a sync provider.

## Design

| Part | Account | Started by | May do |
| --- | --- | --- | --- |
| Service | Virtual account `NT SERVICE\pvb-service-MARK` | Windows, on demand | Keep the state, decide who may talk to it, run the synthetic operation |
| Privileged helper | LocalSystem | An administrator, for each window | Raise one copy of the owner's token to high integrity, nothing else |
| Approval window | Owner, high integrity | The stand, on the desktop of the owner | Show what the service reports, allow or deny one request |
| Agent | Its own account, its own sign-in and window station | The stand, with its token | Ask for the operation, read the state of a request |

Programs and settings belong to the administrators. The service, the agent and the owner each have
a private directory.

**Two named pipes.** The agent can request and query, only the window can decide. Two things stand in
the way of a stranger, and each was measured alone.

1. The access list of the pipe names one account. Remote clients are refused, and nobody but the
   service may add an instance. By default Windows
   [lets everyone read](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)
   from a pipe.
2. For each message the service impersonates the sender and reads the token: account, sign-in
   (logon SID), restriction and integrity level. **No PID takes part in the decision.**

The window checks in turn that the pipe belongs to the account of the service before it draws
anything. The service creates the first instance itself and does not start if the name is taken.

**The window needs a high integrity level.** Windows
[posts messages only to windows of an equal or lower level](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-postmessagew).
At the usual level any program of the owner presses the button Allow. Raising the level
takes a service with the rights of the system.

**A person has to be there.** A request expires after two minutes, sleep included. When the window
closes, the screen is locked, the computer sleeps or another user takes over, the service drops pending
requests and closes the channels of the agent. While no window is attached, it refuses new requests.

## Microsoft Execution Containers

[Microsoft Execution Containers](https://github.com/microsoft/mxc) (MXC) starts programs in
containers of several kinds. Its isolation session is the counterpart of the separate account here.
This comparison comes from its documents of version 1.3.0. **Nothing was run**, see below.

| Question | Separate account of this stand | Isolation session of MXC |
| --- | --- | --- |
| Account of the agent | An ordinary one, made at the installation | [A new one for each sandbox](https://github.com/microsoft/mxc/blob/main/docs/development/architecture/backends/isolation-session/oneshot.md), made and removed by a service of Windows |
| Interface | Its own window station in the session of the owner | A separate session. The agent [reaches neither the desktop nor the clipboard of the owner](https://github.com/microsoft/mxc/blob/main/docs/development/architecture/backends/isolation-session/state-aware-rust.md), and cannot send input |
| Files of the owner | What the access lists allow | The same, plus one exchange directory for each sandbox. No other directory can be shared |
| Network | Not limited here | Not limited, and the caller has to accept that explicitly |
| Administrator | Once for the installation, and a helper for each sign-in | The documents name no such need |
| Who starts it | The helper | A program [in the session of a signed-in person](https://github.com/microsoft/mxc/blob/main/docs/backends/isolation-session/availability.md). From a service it fails |
| Availability | Every Windows since 7 has virtual accounts | [Windows 11 from a build of September 2026](https://github.com/microsoft/mxc/blob/main/docs/backends/process-container/os-version-support.md), and Windows may still leave it off. MXC cannot turn it on |
| Interface for programs | Win32, documented and stable | `Windows.AI.IsolationSession.Preview`. Its description is not public, MXC ships generated bindings |
| Vault service and approval window | Part of the stand | Not part of it. Both are still needed |

- **It replaces the account of the agent, not the boundary.** The service, the check of the token and the
  raised window stay the same. The agent account changes with each sandbox, so the
  service has to learn the new SID each time.
- **It would do more for the interface.** A separate session is a stronger wall than a window station.
- **It cannot be the only way yet**, because a product cannot rely on it being there.

## What needs an administrator, a certificate or an edition of Windows

| Need | For what | Basis |
| --- | --- | --- |
| Administrator, once per installation and removal | Accounts, services, programs in `Program Files` | Measured |
| LocalSystem, for each approval window | Raising the integrity level of a token. The stand has a small service for it | Measured |
| Administrator or a privileged helper, for each agent session | A sign-in of the agent account and a named window station. Here the stand does it, a product needs a helper of its own | Measured |
| Nothing | A restricted token and a separate desktop. An ordinary program [may restrict its own token](https://learn.microsoft.com/en-us/windows/win32/secauthz/restricted-tokens) | Microsoft. The stand made them as an administrator |
| Certificate | None for this stand. Nothing in it is signed | Measured on a hosted runner |
| Certificate | A window above others without a privileged helper: the flag [UIAccess needs a verifiable signature and a protected directory](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-securityoverview) | Microsoft, not used |
| Certificate | Computers with [Smart App Control](https://support.microsoft.com/en-us/windows/security/threat-malware-protection/smart-app-control-frequently-asked-questions), which may stop unsigned programs | Microsoft, not tried |
| Edition of Windows | None is known for the stand: local accounts, services and virtual accounts are not tied to one. Only Windows Server 2025 was measured | Not tried |
| Edition of Windows | [Windows Sandbox](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/) is not in Home. It would be the alternative with a virtual machine | Microsoft, not used |
| Build of Windows | The isolation session of [Microsoft Execution Containers](#microsoft-execution-containers) | Microsoft, not registered on the runner |
