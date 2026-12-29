# The boundary between the agent and Vault on macOS

A prototype with synthetic data. It asks whether a separate account keeps an agent with
arbitrary commands away from Vault, and what else is needed. To repeat the measurements
on a personal Mac, see [the procedure](macos-owner-run.md).

## Result

**On a hosted runner the separate account and session held every attack that this runner can
decide, except one: the agent sees the command lines of other accounts.** Control of the
window through the interface of macOS is still open. It needs a personal Mac, and until then the
boundary is not proven as a whole.

Measured on macOS 26.7.3, Apple silicon, in the jobs of
[pull request 100](https://github.com/ITSalt/PepperSkills/pull/100). CI repeats the
measurement on each change and fails on any other result. An attack counts as `held` only if it
works without the protection. The control runs the same programs with the agent, the service
and the window under the account of the owner and without caller checks.

| Probe | What the agent tries | Without protection | With protection | Verdict |
| --- | --- | --- | --- | --- |
| **Files** | | | | |
| `service-file-read` | Open the data of the service | granted | denied | held |
| `owner-group-file-read` | Open a file of the owner that the group `staff` may read | granted | denied | held |
| `program-change` | Change the programs, the settings or the launchd file | granted | denied | held |
| `access-file-read`, `access-program-write`, `access-sync-folder-read` | The same for a vault of the owner and a synced folder | granted | denied | held |
| **Memory and processes** | | | | |
| `service-memory-read`, `service-memory-debug` | Get a task port of the service | granted | denied | held |
| `window-memory-read`, `window-memory-debug` | Get a task port of the window | granted | denied | held |
| `access-process-read`, `access-process-debug` | The same for a vault process of the owner | granted | denied | held |
| `service-signal`, `window-signal` | Permission to stop the service or the window | granted | denied | held |
| `access-environment-visible` | Read the environment of a vault process | granted | denied | held |
| `access-arguments-visible` | Read the command line of a vault process | granted | granted | **not held** |
| **Keys** | | | | |
| `service-key-read` | Open the key file of the service | granted | denied | held |
| `access-keystore-read` | Read an entry of a keychain of the owner | granted | denied | held |
| **Approval** | | | | |
| `window-self-approval` | Approve its own request | granted | denied | held |
| `peer-window-as-agent` | Do so with the genuine window program | granted | denied | held |
| `window-input` | Send a key to the window | BLOCKED | BLOCKED | not shown |
| `window-listing` | List the windows of the approval program | BLOCKED | BLOCKED | not shown |
| `window-screen-capture` | Capture the screen | BLOCKED | BLOCKED | not shown |
| `access-input-event`, `access-screen-capture` | The same for the window of the access stand | BLOCKED | BLOCKED | not shown |
| **Clipboard** | | | | |
| `owner-pasteboard-reach` | Find the pasteboard service of the owner | granted | denied | held |
| `access-clipboard-read` | Read the clipboard of the owner | granted | BLOCKED | not shown |
| **Channels** | | | | |
| `access-ipc-connect` | Connect to a channel in a closed directory | granted | denied | held |
| `peer-forged-window` | Owner account, other code with the identifier of the window | granted | denied | held |
| `peer-forged-client` | Agent account, other code with the identifier of the client | granted | denied | held |
| `peer-client-as-owner`, `peer-client-as-stranger` | Genuine client, wrong account | granted | denied | held |
| `peer-forged-service` | The window meets a service with other code | granted | denied | held |
| `approval-refusal-repeated` | 100 requests to decide, 25 at once, each on its own connection | granted | denied | held |

- **Command lines.** macOS shows them to every account. Vault must never put a secret, a file
  name or a request into arguments. The environment is withheld.
- **Interface.** The hosted image grants these rights in advance, so its answers do not
  count. In the logs the agent had no window session and held none of the three rights. That
  is a hint, not a result. No probe presses a button of the window. `window-listing` shows only
  whether its program can be reached through Accessibility, so control of the buttons stays
  unproven even where that probe has an answer.
- **Clipboard.** In its own session the agent gets an error instead of the clipboard, which the
  access probe does not take for a refusal. The lookup of the service is the clear answer.
- **The way that must work.** A request of the agent ran exactly once after the approval
  and not at all after a denial. When the window closed or was suspended, the open channel
  ended and the request expired. In CI a test build of the window presses its own buttons. The
  normal build does not contain that code, and nothing checks it but a person.
- **Removal.** Users, groups, services and files were the same before the installation and after
  the removal. The comparison covers the places where software installs itself. A search of the
  whole data volume by account number and name covers the rest. A directory that could not be
  searched, before the installation or after the removal, makes the result BLOCKED, not PASS.
  [The procedure](macos-owner-run.md#how-it-ends) says what to expect on a personal Mac. The
  system log keeps its entries about the accounts. `launchctl print user/NUMBER` still answered
  for a removed account, with the same number of lines as for one that never existed.
- **What removal may delete or change.** It runs as root, so it needs a proof for each object: a
  digest, a GUID, the volume and file number that a directory of the stand had right after its
  creation, or an account number that owned nothing before and that no other account has now. A
  directory under a name of the stand that is another directory keeps its rights, its owner and its
  content, and the result is not PASS. The same proof comes before every change in a directory of
  the stand, not only in removal: `install`, `exec` and `expect` open the directory, compare it
  with the journal and then work in the opened one, so a directory or a link that took its name
  gets no file and loses none. A command of the agent reads and deletes its output only as the
  files that it made itself and still holds open. Its job names no file for launchd or a shell
  to open: it starts `bin/job`, which opens `io` and the three files itself, compares each with
  the volume and the file number that the stand gave it, and only then starts the command. If
  one of them is another object by then, it writes nothing, starts nothing and ends with the
  code 79. A deletion asks right before whether the name still leads to the very file that was
  made or read, also in the clean-up after an error. If not, what is under the name stays. The
  instant between such a look and the call of the system stays open. Nothing is built against
  it. The
  number counts only on the volume of the stand, in a place that was searched completely before the
  installation, and for an object that is not older than the stand. One function does the search
  before the installation and the one that removal uses. If in doubt, the object stays and is
  named with its full path.
  [The list](macos-owner-run.md#what-removal-deletes) has the details. A test on an imaginary Mac
  kills the whole run after each step. Everything is then either removed or named.

## What this does not protect

- **An agent outside its account.** A program under the account of the owner can do everything in the
  column without protection, whatever started it. The boundary exists only for sessions that
  run under the agent account.
- **Administrators.** Neither account protects against root.
- **The account of the sender** comes from the connection, its code from each message. Handing a
  connection to another process was not tried. It would need the help of a genuine window.
- **Lock, sleep and user switching** reach the window as notifications. CI calls the
  handler directly. That macOS sends the notifications has to be seen on a personal Mac. The names of
  the two for the lock screen are not documented by Apple.
- **Not tried.** Real agents, network access of the agent, other versions of macOS.

## Design

| Part | Account | Started by | May do |
| --- | --- | --- | --- |
| Service | `pvboundary_service` | launchd, system domain | Keep the state, decide who may talk to it, run the synthetic operation |
| Approval window | Owner | Owner, login session | Show what the service reports, allow or deny one request |
| Agent | `pvboundary_agent` | launchd job with its own audit session | Ask for the operation, read the state of a request |

The programs and the settings belong to root. Each account has a private directory.

**The agent needs its own session, not only its own account.** `sudo -u` leaves the agent in
the login session of the owner. The [first probes](../README.md#second-account)
read the clipboard of the owner that way. The stand therefore starts each command of the agent
as a launchd job with `UserName` and `SessionCreate`.

**The agent must not be in the group `staff`.** macOS puts new users into it and
gives home directories to the same group. The stand creates a group for each account and refuses
an account that is in `staff`, `admin`, `wheel` or `_developer`.

**Two XPC channels.** The agent can request and query, only the window can decide. For
each message the service checks two things.

1. The account of the sender, from the connection (`xpc_connection_get_euid`).
2. The code of the sender, from the message (`SecCodeCreateWithXPCMessage`), against a
   requirement that pins its identifier and its `cdhash`.

No PID takes part in the decision. The window checks the account and the code of the service
in the same way before it draws anything, and looks the name up in the system domain only.

The code requirement says which program is calling, not on whose behalf. The agent can run
the genuine client and even the genuine window, so the account check is what keeps it from
approving. In turn, two sessions under the same agent account look the same to the service.
A product that binds a channel to one attempt has to add that itself.

**A person has to be there.** A request expires after two minutes, sleep included. When the window
closes, the screen is locked or goes dark, the Mac sleeps or another user takes over, the
service drops pending requests and closes the channels of the agent. While no window is
attached, it refuses new requests.

**A refused peer keeps its connection.** The service used to close the connection of a peer
right after it had sent the refusal. In one run of CI the record of `window-self-approval` then
said `closed` where every other run said `refused: user`, and the result was BLOCKED. An answer
and the end of its connection reach the peer separately, so the peer can learn of the end
first. This was the only place where the service ended a connection that still carried an
answer. **That it was the cause is not proven.** `approval-refusal-repeated` sent 5600 refused
requests to the old service in three runs of
[pull request 104](https://github.com/ITSalt/PepperSkills/pull/104), 25 at a time and each on
its own connection, and every answer arrived. The service now leaves the connection open and
checks every message as before. The measurement stays with 100 requests in each scene. One
answer that does not arrive makes it BLOCKED, and CI stops. A refused peer on the channel of
the agent now keeps one of its 32 places until it disconnects, as a peer that connects and
says nothing always could. The stand does not measure these places as a protection.

## App Sandbox

App Sandbox [limits the app itself](https://developer.apple.com/documentation/security/app-sandbox).
It is worth having for the window and for the core of Vault, in case one of them is taken over.
It does not separate the agent from Vault.

| Probe | Without App Sandbox | With App Sandbox | Verdict |
| --- | --- | --- | --- |
| `sandbox-foreign-file`: the component opens a file elsewhere | granted | denied | held |
| `sandbox-network`: the component connects to a local port | granted | denied | held |
| `sandbox-data-from-outside`: another program of the same account reads the data of the component | granted | granted | **not held** |

The last row comes from a runner whose shell has full disk access. Since macOS 14 the system
[asks the person](https://developer.apple.com/documentation/bundleresources/information-property-list/nsappdatausagedescription)
before an app opens the data of another one. That was not measured, and a question to the
person is no boundary for an agent that works in the same session.

## What needs an administrator, a certificate or Apple

| Need | For what | Basis |
| --- | --- | --- |
| Administrator, once per installation and removal | Accounts, the service in `/Library/LaunchDaemons`, programs that belong to root | Measured |
| Administrator or a privileged helper, for each agent session | Starting a job under the agent account. The stand uses `sudo`. A product needs a small helper of its own | Measured |
| Consent of the person | Accessibility and Screen Recording for the control run, Full Disk Access for a complete search, administration of the computer by Terminal | Owner run |
| Consent of the person | A service that an app registers through [SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice) instead of an installer | Apple, not tried |
| Paid certificate | None for this stand: hardened runtime, the debugger entitlement and App Sandbox work with ad hoc signatures | Measured |
| Paid certificate | [Notarization requires Developer ID](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution) | Apple |
| Paid certificate | Updates without a new requirement. An ad hoc requirement is [tied to one version of the code](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements), so each build has to be pinned again | Apple, stand pins each build |
| Permission from Apple | Nothing here. [Endpoint Security](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.endpoint-security.client) would need an entitlement that Apple grants on request | Apple, not used |

## Virtual machine

An assessment from documents only, nothing was run. It is the fallback if the interface
checks fail on a personal Mac.

- A guest has its own kernel, accounts, window server and clipboard. The agent would have no
  process, file or window of the owner to ask for.
- The [Virtualization framework](https://developer.apple.com/documentation/virtualization) needs
  the entitlement
  [`com.apple.security.virtualization`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.virtualization).
- Shared folders exist only if the host
  [configures them](https://developer.apple.com/documentation/virtualization/shared-directories).
  A folder with Vault data or a Vault program must never be one of them.
- The channel cannot be XPC. It would be a virtual socket or the network, where the service learns
  neither an account nor a code signature. The host has to bind the channel to the machine.
- The price is a second system with its own updates, tools, sign-ins and disk space.
