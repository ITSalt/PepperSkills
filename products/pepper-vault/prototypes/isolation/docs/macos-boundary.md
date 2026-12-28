# The boundary between the agent and Vault on macOS

A prototype with synthetic data. It asks whether a separate account keeps an agent with
arbitrary commands away from Vault, and what else is needed. To repeat the measurements
on a personal Mac, see [the procedure](macos-owner-run.md).

RESULT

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

## App Sandbox

App Sandbox [limits the app itself](https://developer.apple.com/documentation/security/app-sandbox).
It is worth having for the window and for the core of Vault, in case one of them is taken over.
It does not separate the agent from Vault.

SANDBOX

## What needs an administrator, a certificate or Apple

| Need | For what | Basis |
| --- | --- | --- |
| Administrator, once per installation and removal | Accounts, the service in `/Library/LaunchDaemons`, programs that belong to root | Measured |
| Administrator or a privileged helper, for each agent session | Starting a job under the agent account. The stand uses `sudo`. A product needs a small helper of its own | Measured |
| Consent of the person | Accessibility and Screen Recording for the control run, administration of the computer by Terminal | Owner run |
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
