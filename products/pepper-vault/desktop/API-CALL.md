# Calling an API for an agent

On a Mac only and for a trial only: take an invented key and a test server. The agent on your server
asks, you allow it, and your Mac sends one request with a key from the database. The agent learns only
how it ended: it sees neither the key nor the answer of the API.

Prepare the server of the agent and turn requests on as [README.ru.md](./README.ru.md) says (in
Russian). After an update from a build without API calls the section Agents says that the command on
the server has another version. Choose Install on the server.

## Make the action

1. Put the key into the password of an entry or into another hidden field of it. The title, the user
   name, the address and fields that are seen without Show cannot hold the key.
2. Agents → New action → What it does: Call an API.
3. Project `demo`, name `health`. The environment of an API call is always `stage`. Choose the entry.
4. Fill in the rest:

   | Field | Content |
   | --- | --- |
   | Full address | `https://api.example.com/health`. HTTPS only, no parameters after "?" |
   | Field with the key | The hidden field of the entry that holds the key |
   | How to pass the key | `Authorization: Bearer`, a header of your choice such as `X-Api-Key`, or user name and password (Basic) |
   | Accepted statuses | For example `200, 204`. Empty: any from 200 to 299 |
   | Allow a private address | Only for a server in your own network, in a VPN or on this Mac |

5. Select the server that may ask and choose Save. Then Accept requests.

## Try it from the server

1. Make `request.json` on the server. Each new request has a `request_id` of its own, which
   `uuidgen | tr A-Z a-z` prints.

   ```json
   {"version": "1", "task_id": "WP-DEMO-01",
    "attempt_id": "f83e37d8-66d4-4fd7-8cb4-aab4dac13b98",
    "request_id": "4fbd1c08-ab20-4191-9694-a2c7d7a11ede",
    "project": "demo", "environment": "stage",
    "operation": "api.call", "profile": "health"}
   ```

2. Run `~/.local/bin/pepper-vault request --json < request.json` there.
3. On the Mac compare the address, the way of the key, the statuses, the entry and the field in the
   window of the request. Choose Allow.
4. Run the command on the server again. It shows the result, and no second request is sent.

## How it ended

| Window and journal | The agent sees | Meaning |
| --- | --- | --- |
| Accepted | `succeeded` | The server answered with an accepted status. That does not say whether it did anything else |
| Rejected | `failed` | The server answered with another status: check the key and the address |
| The key was not sent | `failed` | No such name or no connection, a certificate that is not valid, a private address that is not allowed, or a value that cannot be sent: empty, with a line break or with a space around it |
| No answer | `unknown` | The connection broke or 10 seconds were over. The key may have arrived. Look on the side of the API and answer in the section Agents; until then the action does not run again |

A server that does not answer at all, for example behind a VPN that is off, also ends as "No answer"
after 10 seconds, although the key has most likely not left. Turn the VPN on or check the server. Then
look on the side of the API whether there was a request, and choose It was done or It was not done in
the section Agents. After that the agent can ask again with a new `request_id`.

If the agent gets `NOT_FOUND`, check that the server is selected in the action and that `operation`
fits: `api.call` for an API, `run.profile` for a program.

The proxy in the settings of the Mac is not used. A VPN with private addresses needs Allow a private
address.
