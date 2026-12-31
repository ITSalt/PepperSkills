# Delivering settings for an agent

On a Mac only and for a trial only: take invented values and a test server. The agent on your server
asks, you see what will change, and allow it. The application replaces one `.env` file on the server as
a whole. The agent learns only how it ended: it sees no value. You restart the service yourself.

Prepare the server of the agent and turn requests on as [README.ru.md](./README.ru.md) says (in
Russian). After an update from a build without deliveries the section Agents says that the command on
the server has another version. Choose Install on the server.

## Prepare the server

It takes Linux x86_64 with systemd and `sudo`, and a file with settings in a **directory of its own**
that belongs to the account of the service, not to root. [The page of the receiver](../receiver/README.ru.md)
says how to move the file and what it may hold (in Russian). For a trial this is enough:

```console
$ sudo useradd --system --shell /usr/sbin/nologin demo
$ sudo install -d -o demo -m 700 /srv/demo/env
$ printf 'KEEP=former\nOLD=former\n' | sudo -u demo tee /srv/demo/env/app.env
$ sudo chmod 600 /srv/demo/env/app.env
```

The application logs in to this server directly. If the SSH settings lead there through another server
(`ProxyJump`, `ProxyCommand`), a delivery does not work yet.

## Connect a delivery

1. Agents → Delivery of settings → Connect a delivery. Choose the server and a name for the target, for
   example `app`. Enter the account of the service, `demo`, and the file, `/srv/demo/env/app.env`. The
   application makes a key for this alone and copies the receiver to the server.
2. Log in to the server in a terminal and run the command from the window. It checks the program,
   shows the names in the file and tells what it adds. Write `yes`.
3. Paste the last line that it has printed into the window and choose Connect. The window has to say
   "The server answers. The delivery is ready."

For a second file connect another delivery with another name and another directory.

## Make the action

1. A setting is a field of an entry whose name has capital Latin letters, digits and underscores, like
   `API_TOKEN`. Open the entry, choose Add a setting and enter the name and the value. Remove next
   to a setting takes it away. The import of a `.env` file makes such fields by itself.
2. For a trial add `KEEP` and `TOKEN` with invented values. A value may have Latin letters, digits and
   the signs `_./:@%+=,-`.
3. Agents → New action → What it does: Deliver settings. Project `demo`, environment `stage` or `prod`,
   name `settings`. Choose the entry and where to deliver. The window lists the settings that are sent.
4. Select the server that may ask and choose Save. Then Accept requests.

If the address of the entry is filled in, it is sent too, as the setting `URL`.

**All settings of the entry are sent, and the file is replaced as a whole.** What the entry does not have
is not in the file afterwards. So make an entry of its own for each file.

## Try it from the server

1. Make `request.json` on the server. Each new request has a `request_id` of its own, which
   `uuidgen | tr A-Z a-z` prints.

   ```json
   {"version": "1", "task_id": "WP-DEMO-01",
    "attempt_id": "f83e37d8-66d4-4fd7-8cb4-aab4dac13b98",
    "request_id": "5fbd1c08-ab20-4191-9694-a2c7d7a11ede",
    "project": "demo", "environment": "stage",
    "operation": "deploy.env", "profile": "settings"}
   ```

2. Run `~/.local/bin/pepper-vault request --json < request.json` there.
3. On the Mac the application asks the server what will change. Compare the server, the file, the
   environment and the names in the window of the request: `TOKEN` is new, `KEEP` is replaced, `OLD` is
   removed. Choose Allow.
4. Look at the file on the server: `sudo cat /srv/demo/env/app.env`. This trial has no service, so
   there is nothing to restart. A real service is restarted by you after a delivery.
5. Run the command of the agent on the server again: it shows the result, and nothing is sent a second
   time.

Until the server has answered, or if its answer is out of date (after 4 minutes), Allow does not work.
The window says why, and Try again asks once more.

## How it ended

| Window and journal | The agent sees | What to do |
| --- | --- | --- |
| The file on the server is replaced | `succeeded` | Restart the service |
| The server has refused, and the file is as it was | `failed` | The reason is next to it. If the file was changed by hand, put the change into the entry, then run on the server `sudo pepper-vault-receiver accept app` |
| The settings were not sent | `failed` | The reason is next to it. Nothing has left your Mac |
| The settings were sent, and the result is not known | `unknown` | Choose Find out in the section Agents |

Find out asks the server and sends nothing a second time. It works after a restart of the application
too. The file is whole in any case, the former or the new one. If the server does not remember this
delivery, look at the file yourself and choose It was done or It was not done. Until then the action
does not run again.

To get the former file back within a day, run `sudo pepper-vault-receiver restore app` on the server.
[The page of the receiver](../receiver/README.ru.md) has the rest, also what to do if the key is lost.

## Remove

1. Remove the action, then choose Remove at the delivery: its key is deleted from this Mac.
2. On the server run `sudo pepper-vault-receiver remove app`. The file with the settings stays.

If the agent gets `NOT_FOUND`, check that the server is selected in the action, that the environment is
the same and that `operation` is `deploy.env`.
