# Operate TWT Cast

[Français](exploitation.md) · English

This guide covers 0.9.0-beta1. For a first installation, follow the
[installation guide](installation.en.md). To update from 0.8.3, see
[moving to TWT Cast (in French)](passage-twt-cast.md).

With Compose, put the settings in `.env`, based on [.env.example](../.env.example)
(comments mostly in French).
The Debian service reads `/etc/twt-cast/server.env`, and the client uses the
environment of the graphical session. The `192.0.2.x` addresses and the
`example.org` domains are examples to replace.

- [Use the Rust artefacts](#use-the-rust-artefacts)
- [Roles, outputs and ports](#roles-outputs-and-ports)
- [Discovery and pairing on the local network](#discovery-and-pairing-on-the-local-network)
- [Displays outside the local network](#displays-outside-the-local-network)
- [Display calendar](#display-calendar)
- [Accounts, passwords and second factor](#accounts-passwords-and-second-factor)
- [Sign-in with an identity provider](#sign-in-with-an-identity-provider)
- [Access from the internet](#access-from-the-internet)
- [Sign-up by email](#sign-up-by-email)
- [Experimental web player](#experimental-web-player)
- [Display limit per workspace](#display-limit-per-workspace)
- [MQTT and Home Assistant](#mqtt-and-home-assistant)
- [Backup and restore](#backup-and-restore)
- [Logs and metrics](#logs-and-metrics)
- [Commands](#commands)
- [Advanced settings](#advanced-settings)
- [Known limits](#known-limits)

## Use the Rust artefacts

The project’s own checks (“qualification”) build the binary, the embedded JavaScript
player and the Chromium agent from the tested commit. To try an image that you built
yourself in the `client` or `both` role, set `DISPLAY_IMAGE` and the role in `.env`.
`twt-cast-rust:local` is an example name. For the published image, follow the
[installation guide](installation.en.md#install-a-display-agent-with-docker).
On Debian 13 with AppArmor, load the dedicated profile on the host and add the
kiosk Compose file.

```bash
sudo apparmor_parser -r -W compose/kiosk/twt-cast-kiosk
DISPLAY_IMAGE=twt-cast-rust:local docker compose --env-file .env \
  -f compose/compose.yaml -f compose/kiosk-rust.yaml up -d --pull never
```

The profiles keep Docker’s restrictions and allow the namespaces that the Chromium
sandbox needs in the container. The server role alone uses
`compose/controller.yaml`. [Docker AppArmor profiles](https://docs.docker.com/engine/security/apparmor/) · [Docker seccomp profiles](https://docs.docker.com/engine/security/seccomp/)

On Debian 13 amd64, put the `.deb` files of one Rust build and their `SHA256SUMS`
file in the same folder. Once the checksums are verified, install the common
package and the role you want.

```bash
sha256sum --check SHA256SUMS
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-server_*_all.deb
```

Configure the server in `/etc/twt-cast/server.env`, then start
`twt-cast-server.service` yourself.

```bash
sudo systemctl start twt-cast-server.service
```

For the graphical agent, install the client package with the common package, then
run `twt-cast-client` from the user’s X11 session.

```bash
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-client_*_amd64.deb
twt-cast-client
```

The client launcher uses `DISPLAY_DATA_DIR` if the variable is set. Otherwise, it
keeps its state in `twt-cast` under `XDG_STATE_HOME`, which defaults to
`~/.local/state`. [Debian packaging and qualification (in French)](../packaging/public-debian/README.md)

## Roles, outputs and ports

`DISPLAY_ROLE` sets what the machine does:

| Value | Purpose |
|---|---|
| `server` | Web controller only |
| `client` | Agent: shows the pages on the outputs of the machine |
| `both` | Controller on one display of the machine, agent on the others |

```dotenv
# Agent only. Empty DISPLAY_OUTPUTS: every detected output.
DISPLAY_ROLE=client
DISPLAY_AGENT_HOST=192.0.2.11
DISPLAY_OUTPUTS=
```

```dotenv
# Controller and agent on the same machine.
DISPLAY_ROLE=both
DISPLAY_PUBLIC_HOST=192.0.2.10
DISPLAY_AGENT_HOST=192.0.2.10
DISPLAY_OUTPUTS=vga
DISPLAY_DASHBOARD_OUTPUT=internal
```

In `both` mode, `DISPLAY_OUTPUTS` and `DISPLAY_DASHBOARD_OUTPUT` are required and
must differ. The values are X11 output names, as listed by `xrandr --query`, or a
selector: `internal` (`LVDS`, `eDP`) or `vga` (`VGA-0`, `VGA1`). The X11 session
must be open before the agent starts.
The Rust agent shows its pages with Chromium, provided by Debian.
Keep a window manager running in this session: without one, Chromium leaves a black
border one pixel wide on the right and bottom of the screen.

The agent of the same machine can also be added through `127.0.0.1`, on its
`DISPLAY_AGENT_PORT` port (8781 by default). If you use another port, give this value to
the controller too. A display that got no address from DHCP (it shows
`169.254.x.x`) cannot be added: give it an address first.

| Port | Listens on | Use |
|---|---|---|
| TCP 8780 | network | Controller, HTTPS |
| TCP 8781 | network | Agent, HTTPS |
| TCP 8782 | loopback | Controller metrics |
| TCP 8783 | loopback | Agent metrics |
| TCP 8784 | network | [Experimental relay (in French)](relay-operations.md), only if enabled |
| UDP 5353 | network | mDNS discovery, only if enabled |

The controller must reach the agents on 8781, and the agents must reach the
controller on 8780. Also open 8781 to the administration network, to scan the QR codes.

### When the controller stops responding

A display that is on keeps its page. “Connexion au contrôleur…” (“Connecting to the
controller…”) appears at the bottom left, then disappears when the controller is back,
without reloading the page. The messages that agents and web players show are in French
in 0.9.0-beta1; the next version can [show them in English](installation.en.md#display-language).
The console always tells you that the display cannot be reached.

| Display | The message appears | It disappears |
|---|---|---|
| Agent on the local network | after three checks without an answer, about 30 seconds | after two successful checks |
| Remote agent | 30 to 40 seconds after the last exchange | at most 10 seconds after reconnecting |
| Web player | as soon as the loss is noticed, within 45 seconds; the time of the last exchange is added after 2 minutes, or at once if the device has no network | on reconnecting |

- If no page was chosen, an agent shows the waiting screen “On se reconnecte”
  (“Reconnecting”).
- A display that is off stays off.
- An agent restarted during the outage opens its page again. If the page does not load, or
  if its server answers with an error, the display stays dark with the message, and the
  agent tries again 5 seconds after each failure.
- Agents and players reconnect by themselves, at most about 30 seconds after the
  controller is back.
- A web player reloaded during the outage does not get its page back: the controller is
  what serves the player. Reload the tab once the controller is back.

## Discovery and pairing on the local network

`DISPLAY_DISCOVERY_CIDR` turns discovery on and limits the agent addresses it
accepts, for example `192.0.2.0/24`. If it is empty, discovery is off.

1. The display shows a six-digit code, a QR code and the agent address. The code
   changes every five minutes.
2. Scan the QR code, or choose “Add a display” in the console, then the detected
   display, and enter its code. If it is not listed, “It is not in the list” asks for its
   address and its code.
3. Check the confirmation page on the display, then choose the page to show.

Five wrong codes sent from one address block it for one minute, then for longer and
longer, up to five minutes.

**Trust on first connection.** The controller remembers the agent’s certificate during
pairing and requires it afterwards. The code only proves that you can see the display:
someone intercepting the traffic at that moment could pass for the agent. Pair on a
network you trust.

## Displays outside the local network

An agent that the controller cannot reach opens the connection itself, without any
inbound port.

| Variable | Where | Purpose |
|---|---|---|
| `DISPLAY_PUBLIC_URL` | controller | Public HTTPS origin, for example `https://display.example.org` |
| `DISPLAY_REMOTE_URL` | agent | This same origin; empty: no outbound connection |
| `DISPLAY_ENROLMENT_TOKEN` | agent | Single-use token, optional |

There are two ways to add the display:

- **With a token**: in the console, “Add a display”, “Elsewhere, connected over the
  internet”, then “Nobody can read the display: use a token”. The token is valid for
  15 minutes and shown only once. Copy the lines shown into the agent’s `.env`, then start
  the agent.
- **With a code**: start the agent with `DISPLAY_REMOTE_URL` only. The display shows an
  eight-character code, valid for 10 minutes, to enter in the same place.

The public origin must present a certificate that the system trusts: here, the agent
refuses the controller’s self-signed certificate. As long as `DISPLAY_REMOTE_URL` is set,
an unpaired output can no longer be paired over the local network.

The page and the power state you choose are kept, and applied on reconnection.
“Refresh” is refused if the display is offline, and is never replayed. A display is
declared offline after 60 seconds without news. The proxy must let WebSockets through and
keep an idle connection open for more than 20 seconds, the interval of the heartbeat;
60 seconds is a safe value.

## Display calendar

The calendar chooses in advance what each display shows. You set it up in the console; the
controller then follows it, whether the console is open or not.

- **Saved pages**: a name and a link. Changing the link changes it everywhere the page is
  used. A page still in use cannot be deleted.
- **Slot**: a page, days and times. It repeats every week or happens only once, and can end
  after midnight. A slot for a single day takes priority over the weekly ones.
- **Pages taking turns** (“Alternate pages” in the console): 2 to 20 pages one after the other, each for 10 seconds to 1 hour,
  for as long as the slot lasts. The first round starts with the slot. The display reloads
  the page at each change: on a small device, choose long durations.
- **Display off**: the display turns off at the start of the slot and back on at the end, on
  the page planned for that moment. Offered only for the displays that TWT Cast can turn off
  and on; a web player is not one of them.
- **Usual page**: what the display shows outside of slots. It is the page it was showing
  before its first slot, and you change it in the calendar.
- **Refresh**: the page reloads at the chosen time, without changing its link.

A display without any slot or refresh works as before: the calendar sends it nothing.

**Changing the page by hand.** A page sent from the console, MQTT or an API token, or a
shared resource, stays until the next time a slot starts or ends. The display’s details say
until when, and offer “Resume the schedule”. If nothing else is planned, this page becomes
the usual page.

**Turning a display on or off by hand.** If the display has a “Display off” slot, current or
upcoming, it follows its schedule again at the next planned change. Otherwise, it stays as
you left it: the calendar does not turn on a display that it does not have to turn off. A
page sent to a display that is off does not turn it on. A slot that you add for right now
counts as a planned change.

**Display out of reach.** When the display comes back, the controller sends the page for
that moment, not the ones it missed, and at most one refresh. A display on the local network
is tried again after 5 seconds, then less and less often, down to once a minute. While the
controller is down, the display keeps its last page even if a slot starts, and it does not
turn off or on at the planned time.

**Time.** The time zone is set for the whole workspace, in the calendar. If it is not set,
`DISPLAY_TIMEZONE` applies. Daylight saving changes are followed: a skipped time becomes the
first moment after it, and a repeated time counts once.

**Limits.** 200 slots and 200 refreshes per display, until the end of 2099. A web player
accepts only `https` links.

## Accounts, passwords and second factor

These modes are available when local sign-in is enabled.

| Setting | Resulting mode |
|---|---|
| Neither email nor password | The first account is created on `/setup`, with the setup code |
| `DISPLAY_ADMIN_EMAIL` and `DISPLAY_ADMIN_PASSWORD` | Account defined by the configuration, sign-in by email |
| `DISPLAY_ADMIN_PASSWORD` only | Shared password, without email or second factor |

**Do not expose the “password only” mode to the internet**: a single secret would then
be the controller’s only protection.

**Setup code.** It is written to `setup.code`, in the data folder, at each start as long as
no account exists. It is never written to the logs. The machine’s own display also shows it,
only for requests that come from the machine itself. **A proxy installed on this machine
must be listed in `DISPLAY_TRUSTED_PROXIES`**: otherwise its visitors would see this code.

**Password.** At least 12 characters for an account with an email. For an account created
from the web, change the password on the “Account and access” page. For an account defined by
the configuration, change it in `.env`, then restart; its sessions are closed. The same goes for
the shared password.
Changing `DISPLAY_ADMIN_EMAIL` deletes the old account and its second factor.
`DISPLAY_ADMIN_PASSWORD_B64` accepts the password in Base64, for characters that `.env` does
not handle well; this is not encryption.

**Second factor (TOTP).** Enable it on the “Account and access” page. Ten single-use recovery codes are
then shown, only once. A recovery code replaces the code from the app; generating a new list
cancels the old one.

**Sessions.** They expire after `DISPLAY_SESSION_HOURS` hours without activity (1 to 168, 12
by default). In “password only” mode, they last 31 days.

**Sign-in attempts.** Above these thresholds, the answer is `429` with `Retry-After`:

| Scope | Threshold |
|---|---|
| One IP address | 10 failures in 10 minutes |
| One account from one IP address | Growing delay from 5 failures in 15 minutes, 60 seconds at most |
| One account, all addresses | 60 seconds after 100 failures in 15 minutes |

These counters are kept in memory and start again from zero on restart.

## Sign-in with an identity provider

The controller uses one-auth 0.2 for OIDC and for authentication by a proxy.
Local accounts stay available by default with `AUTH_LOCAL_ENABLED=true`.
TWT Cast manages the workspaces and the rights of the accounts.

To enable an OIDC provider, set its HTTPS issuer and the client registered with that
provider. Pass these variables to the environment of the service, for example with a
Compose override for Docker.

```dotenv
DISPLAY_PUBLIC_URL=https://display.example.org
AUTH_LOCAL_ENABLED=true
AUTH_OIDC_PROVIDERS=keycloak
AUTH_OIDC_KEYCLOAK_ISSUER=https://sso.example.org/realms/ecrans
AUTH_OIDC_KEYCLOAK_CLIENT_ID=twt-cast
AUTH_OIDC_KEYCLOAK_CLIENT_SECRET_FILE=/run/secrets/twt-cast-oidc
```

Register the callback `https://display.example.org/login/oidc/keycloak/callback` with the
provider. To link an account, open “Account and access” and confirm your identity again if asked. The
controller then finds the account by the OIDC issuer and subject. An unknown identity is
refused by default. The `AUTH_OIDC_KEYCLOAK_PROVISION_DOMAINS` setting explicitly allows new
accounts by domain, if the email address is verified and no account uses it yet.

A sensitive change from a federated session asks for a new proof from the same subject.
Signing out revokes the TWT Cast session.
In proxy mode, `AUTH_PROXY_TRUSTED_NETWORKS` sets the TCP peers that the controller trusts
for the identity. [one-auth decisions and settings (in French)](specs/lot-5-comptes.md#44-décision-pour-le-portage-rust)

## Access from the internet

Only the controller should be published. Never publish the agents or the metrics ports.

| Variable | Purpose | Default |
|---|---|---|
| `DISPLAY_PUBLIC_URL` | Public HTTPS origin, without a path. Set it on the agents too: it is the target of their QR code | empty |
| `DISPLAY_TRUSTED_PROXIES` | Addresses of the proxies allowed to provide the visitor’s address | none |
| `DISPLAY_CLIENT_IP_HEADER` | Header that carries this address | `CF-Connecting-IP` |

- **Trusted proxy.** Declare only the address that the controller sees, for example
  `192.0.2.2/32`, never a whole network. Without this variable, all visitors share the same
  attempt limit.
- **Header.** It can be trusted only if nobody can reach the proxy directly. Otherwise a
  visitor can forge it and bypass the limit per address.
- **Certificate.** The controller speaks only HTTPS, with a self-signed certificate. The
  proxy must connect to it over `https://` and, preferably, accept only this certificate. Do
  not replace it: the agents remember it.
- **Security headers.** The controller sends HSTS, the content policy and the other headers.
  The proxy has nothing to add.

## Sign-up by email

It is off by default. To open it:

```dotenv
DISPLAY_SIGNUP_ENABLED=true
DISPLAY_PUBLIC_URL=https://display.example.org
DISPLAY_SMTP_HOST=smtp.example.org
DISPLAY_MAIL_FROM=display@example.org
```

`DISPLAY_SMTP_SECURITY` is `starttls` (port 587 by default) or `tls`. The server’s
certificate is always verified; `DISPLAY_SMTP_CA_FILE` points to a private authority.
If the server needs a login, provide `DISPLAY_SMTP_USER` and one password only:
`DISPLAY_SMTP_PASSWORD` or `DISPLAY_SMTP_PASSWORD_B64`.

Visitors confirm their address with a link valid for 24 hours, then enter their password
again. They get an empty workspace, without access to the displays of the local network or
to MQTT. Requests are limited, per hour, to 5 per IP address, 3 per recipient and 200 for the
controller.

With SMTP, “Forgot your password?” sends a link valid for one hour. The second factor stays
active. Without SMTP, use the `reset-password` command.

The “Account and access” page can also delete the account, its workspace and its displays. An account
defined by the configuration is removed in the configuration.

## Experimental web player

`DISPLAY_READER_URL=https://reader.example.org` turns a browser into a display. You also
need `DISPLAY_PUBLIC_URL`, on **another host name**: changing the port is not enough to
isolate the cookies. The proxy routes both hosts to the controller.
The controller embeds the JavaScript player from `twt_cast/reader`.

The code shown by the player is confirmed in the console. The session lasts 30 days,
extended by use; `DISPLAY_READER_MAX_DAYS` sets a maximum.

The pages shown must use HTTPS and accept being embedded in another page. A player that has
loaded a page does not prove that the page is visible. Safari on iPad, and Chrome and Edge on
Windows, have not been tested on real devices.

## Display limit per workspace

Without any setting, there is no limit (`DISPLAY_ENTITLEMENTS=allow_all`). To apply one:

```dotenv
DISPLAY_ENTITLEMENTS=limits
DISPLAY_DEFAULT_MAX_SCREENS=2
```

Remote displays and web players count; displays on the local network do not. A plan specific
to one workspace replaces this default:

```bash
docker compose --env-file .env -f compose/compose.yaml exec twt-cast twt-cast set-plan 12345678-1234-4234-8234-123456789abc --max-screens 3
```

- `--max-screens unlimited` removes the limit for this workspace.
- `--period-end 2030-01-01T00:00:00Z` sets an end date. `DISPLAY_GRACE_DAYS` days later (14
  by default), the default limit applies again.
- **The command replaces the whole plan**: without `--period-end`, the previous end date is
  erased.

Lowering a limit does not remove any display: only additions are refused.
`usage-report` gives the identifier and the usage of each workspace in JSON, without
addresses or names.

## MQTT and Home Assistant

Enable it on the controller, once the displays are paired:

```dotenv
DISPLAY_MQTT_ENABLED=true
DISPLAY_MQTT_BROKER=192.0.2.30
DISPLAY_MQTT_USERNAME=display
DISPLAY_MQTT_PASSWORD_B64=
DISPLAY_MQTT_HOSTS=screen-1=192.0.2.11,screen-2=192.0.2.12
```

Encode the password with `printf %s "$PASSWORD" | base64`. The connection to the broker is
not encrypted: keep it on a network you trust.

| Topic | Purpose |
|---|---|
| `kiosk/cmd` | `on`, `off` or `toggle` for every declared host |
| `kiosk/<host>/cmd` | Same command for every output of one host |
| `kiosk/<host>/url` | Page to show |
| `kiosk/display/<id>/cmd` | Same command for a single output |
| `kiosk/state`, `…/state`, `…/availability`, `…/url/state` | Published states |

The Home Assistant entities are created under `DISPLAY_MQTT_DISCOVERY_PREFIX`
(`homeassistant` by default). A command retained by the broker is ignored, so that it is not
replayed on reconnection. Stop any other program that uses these topics.

## Backup and restore

The data folder contains the database, the certificate and the keys. Stop the controller,
then copy the **whole** folder. Protect the copy like a secret.

When a new version changes the database, the controller first makes a verified copy,
`controller.sqlite3.v<version>-<date>.bak`, in the same folder.

To restore, keep the controller stopped and put the folder back in place.
Then run `restore-invalidate`, as shown below, before you start the service again. This command
also migrates a database from the `v0.8.3-beta1` beta.

If the database is older than that beta, migrate it first, with the controller still stopped.
The `twt-cast-storage` tool is not in the image or the packages: it is a build target of this
repository, used to qualify the storage.

```bash
twt-cast-storage migrate /path/to/controller.sqlite3
```

In every case, run the invalidation on the restored folder with the Rust image.

```bash
docker compose --env-file .env -f compose/compose.yaml run --rm --no-deps --entrypoint twt-cast twt-cast restore-invalidate
```

This command closes the application sessions and cancels the pending pairings, the email
links, the enrolment tokens, the API tokens and the recovery codes. It keeps the accounts,
the second factor, the identity links, the plans, the displays, the saved pages and the
calendar.
**If it fails, do not restart the service.**

After the restart:

- check the pages, the displays and the calendar: changes made after the backup are lost.
  The controller follows the restored schedule at once;
- choose the page again for the displays on the local network that have no schedule: they
  keep the last one they received;
- generate new recovery codes;
- use “Pair this player again” for each web player: it keeps its page and does not count as one
  more display.

## Logs and metrics

The controller writes sign-in events to its output, in the form `auth event=…`: `login_ok`,
`login_failed`, `login_blocked`, `totp_failed`, `account_created`, `password_changed`,
`display_pairing`, and so on. Accounts appear as a fingerprint, never as their address.
Codes, tokens and tickets are masked in the request log.

Behind a proxy, watch for `client_ip_header_missing`: the visitor’s address does not arrive,
and the attempt limit becomes shared by everyone.

| Address | Prometheus metrics |
|---|---|
| `http://127.0.0.1:8782/metrics` | `display_controller_up`, `display_controller_displays` |
| `http://127.0.0.1:8783/metrics` | `display_agent_up`, `display_connected`, `display_power_on`, `display_server_online`, per output |

## Commands

The `twt-cast` binary gives access to the controller commands. With Compose, use the service
that runs the Rust image.

```bash
docker compose --env-file .env -f compose/compose.yaml exec twt-cast twt-cast reset-totp user@example.org
```

| Command | Effect |
|---|---|
| `--version` | Shows the version embedded in the binary |
| `create-account <email>` | Adds an account and its workspace. Refused in “password only” mode |
| `reset-password <email>` | Changes the password and closes the sessions; keeps the second factor |
| `reset-totp <email>` | Removes the second factor. First verify the identity of the person asking |
| `delete-account <email>` | Deletes the account, its workspace and its displays. Then restart the controller |
| `set-plan <workspace> --max-screens <n>` | Sets the limit of a workspace |
| `show-plan <workspace>` | Shows this limit and the usage |
| `usage-report` | Gives the usage of every workspace |
| `restore-invalidate` | Only after a restore, with the controller stopped |
| `check-workspace-integrity <database>` | Produces a JSON report on the integrity of the workspaces in the given database |

The commands answer in French for now. The password is asked for twice in the terminal (“Mot de
passe”, then “Confirmez le mot de passe”), never as an argument. `reset-password` and
`delete-account` refuse an account defined by the configuration.

## Advanced settings

`compose/compose.yaml` does not pass these variables on: add them to its `environment`
section.

| Variable | Purpose | Default |
|---|---|---|
| `DISPLAY_SERVER_PORT` | Controller port | `8780` |
| `DISPLAY_AGENT_PORT` | Agent port | `8781` |
| `DISPLAY_SERVER_METRICS_PORT` | Controller metrics | `8782` |
| `DISPLAY_AGENT_METRICS_PORT` | Agent metrics | `8783` |
| `TWT_CAST_CONSOLE_APP` | `0` keeps the old pages instead of the console. They have no calendar, saved pages, API tokens or list of sessions. Both Compose files already pass it on | empty: console on |
| `DISPLAY_LOW_POWER` | `1` removes the animations, for a slow machine | empty |
| `DISPLAY_POWER_BACKEND` | Command that powers the outputs: `xrandr` or `wlopm`. The image does not contain `wlopm` | `xrandr` |

See also [display performance (in French)](kiosk-performance.md) on a slow machine.

## Known limits

- Outputs are detected at start: after plugging a display back in, restart the agent.
- The number of agent connections is not limited per address; only pending requests are
  limited: 20 in total, at most 5 per address.
- WebSockets through a proxy, the video outputs and actually turning a display off must be
  checked on each installation.
