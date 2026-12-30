# Pepper Vault access

An agent asks for an action by its address, `vault://project/environment/name`.
The owner confirms it in the application, and the agent learns only how it ended.
The rules come from the [contracts](../../../../docs/pepper-vault/03-contracts.ru.md),
sections 1 to 4. Use synthetic data only.

**There is one operation, `run.profile`, for dev and stage.** It works on macOS and
Linux. On Windows the crate builds, `Controller::open` refuses, and the command
answers `disabled`.

| Module | Content |
| --- | --- |
| [controller](./src/controller.rs) | `Controller`: the decisions, for the window and for the agent |
| [registry](./src/registry.rs) | Profiles, requests and the journal in `access.sqlite` |
| [traits](./src/traits.rs) | What the neighbours provide: `Subject`, `Values`, `Executor` |
| [server](./src/server.rs) | The local socket |
| [wire](./src/wire.rs) | Input, answers, errors and exit codes |
| [client](./src/client.rs), [mcp](./src/mcp.rs) | The two ways of an agent, both in the command `pepper-vault` |

## Connect the parts

The controller lives in the application of the owner. The application gives it three
parts and a socket:

```rust,ignore
let parts = Parts { subject, values, executor };
let controller = Arc::new(Controller::open(&directory, parts)?);
controller.start()?; // only where the boundary around the agent is confirmed
let server = Server::start(listener, controller.clone())?; // until it is dropped
```

| Trait | Who asks what |
| --- | --- |
| `Subject` | Who is at the other end: the verified account, the attempt, its task and the actions that the owner allowed it. And whether that session still runs |
| `Values` | The revision of an open database, and the fields of one entry at exactly this revision |
| `Executor` | Compare the fingerprint, run the program once, say how it ended |

The controller calls them without holding its lock, so they may call it back. Whoever
makes the socket decides where it lies and who reaches it.

The application also reports what it knows first: `base_changed` when a database is
closed or saved, `attempt_ended` when a session ends.

| For the window | |
| --- | --- |
| `waiting` | Requests with the whole action: program, arguments, entry, names of fields, account, seconds left |
| `approve`, then `run` | `approve` gives a `Grant`, and `run` spends it. `run` returns when the program has ended, so it needs a thread of its own |
| `deny`, `stop_all` | `stop_all` also accepts and runs nothing until the next `start`, even if it cannot be written down. This is not remembered after a restart |
| `profiles`, `save_profile`, `remove_profile` | A change revokes the requests that wait for the profile |
| `unsettled`, `settle` | Actions without a known result, and what the owner has found out |
| `journal` | By project, attempt, time and state |

## Ask as an agent

`PEPPER_VAULT_SOCKET` holds the path of the socket. It is not a secret. The command
reads one object and prints one:

```console
$ pepper-vault request --json < request.json
{"request_id":"dcc74e70-ab20-4191-9694-a2c7d7a11ede","state":"pending","version":"1"}
$ echo '{"version":"1","request_id":"dcc74e70-ab20-4191-9694-a2c7d7a11ede"}' |
    pepper-vault status --json
{"request_id":"dcc74e70-ab20-4191-9694-a2c7d7a11ede","state":"succeeded","version":"1"}
```

[request.json](../../../../docs/pepper-vault/examples/request.json) is the published
example. `task_id` and `attempt_id` must be those of the session. `capabilities` takes
`{}`, and `cancel` takes the same input as `status`.

| Exit code | Errors |
| --- | --- |
| 0 | None. Read `state`: pending and denied are answers too |
| 2 | `INVALID`, `UNSUPPORTED` |
| 3 | `FORBIDDEN`, `NOT_FOUND` |
| 4 | `LOCKED`, `BUSY`, `UNAVAILABLE` |
| 5 | `CONFLICT`, `STALE` |

`pepper-vault mcp` offers the same calls over stdio as `vault_capabilities`,
`vault_request`, `vault_status` and `vault_cancel`, with the same objects as results:

```json
{"mcpServers": {"pepper-vault": {"command": "pepper-vault", "args": ["mcp"]}}}
```

The schemas of the tools are simpler than the published ones: some clients refuse
alternatives at the top of a schema. The rules are the same, since the server reads
the input of both ways with the same code.

## What holds

- **A request waits 5 minutes, an approval can be spent for 60 seconds.** Two clocks
  measure it, so neither sleep nor a clock that was set back makes it longer.
- **The same `request_id` is the same request.** A repeat gets its state. Another content
  is a `CONFLICT`.
- **The approval is spent and written into the journal in one transaction, and only then
  are the values read.** If the journal fails, nothing is given.
- **Nothing runs twice.** After a restart, what waited is revoked, and what had begun is
  `unknown`. That blocks its address, also for new requests, until the owner settles it.
- **A request of somebody else, a profile that this attempt may not use and one that does
  not exist give the same `NOT_FOUND`.** There is no list of profiles for an agent.
- **No value is stored or logged.** The registry names the database, the entry and the
  fields. An executor returns one of three results and no text.
- **Nothing of a panic in the executor is printed.** Its text could hold a value, so stderr
  says only that the action ended without a known result. Other panics are reported as
  ever. An executor that gives values to a thread of its own calls `quietly` there, and
  an application with a panic hook sets it before `Controller::open`.
- **One process has the registry open.** The file has mode 0600. If somebody else owns it or
  has rights to it, or can write to its directory, it is refused.

## Not covered

- An access list on macOS that gives others rights to the registry is not noticed.
- The registry is never shortened. One attempt can have 16 requests waiting, but it can
  cancel and ask again.
- A list of waiting requests is asked for, not announced.
