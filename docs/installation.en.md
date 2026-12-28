# Install TWT Cast

[Français](installation.fr.md) · English

[Pre-release v0.9.0-beta1](https://github.com/TWTCloud/twt-cast/releases/tag/v0.9.0-beta1) · [What’s new and what was tested (in French)](notes-0.9.0-beta1.md) · [GHCR package](https://github.com/orgs/TWTCloud/packages/container/package/twt-cast)

For **Linux x86-64 (`linux/amd64`)**. If you already use 0.8.3, published under the name Display Control, follow [moving to TWT Cast (in French)](passage-twt-cast.md) instead.

## Install the Debian 13 packages

> The APT repository opens with the next version. Until then, [download the Debian files](#download-the-debian-files).

On Debian 13 amd64, install the controller from the Stable channel:

```bash
curl -fsSL https://www.twtcast.com/install.sh | sudo bash
```

On the display host, install the client, then run `twt-cast-client` in your X11 session:

```bash
curl -fsSL https://www.twtcast.com/install.sh | sudo bash -s -- --client
```

Add `--test` after `sudo bash -s --` to use the Test channel, with `--client` for a display host. The command requires the [selected channel to be published](update-channels.md#update-with-apt).

### Download the Debian files

Download the `.deb` archives and `SHA256SUMS` from the [v0.9.0-beta1 pre-release](https://github.com/TWTCloud/twt-cast/releases/tag/v0.9.0-beta1) into the same folder:

```bash
sha256sum --check SHA256SUMS
sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-server_*_all.deb
```

For a display host, use `sudo apt install ./twt-cast_*_amd64.deb ./twt-cast-client_*_amd64.deb` and run `twt-cast-client` in your X11 session. If you install from downloaded files, add the TWT Cast source to receive new versions through APT.

### Activate the controller

```bash
sudo systemctl enable --now twt-cast-server.service
```

Open `https://ADDRESS:8780/setup`. Check the self-signed certificate fingerprint in the logs before trusting it. The service listens on every interface of the machine. Configure its firewall and read the first-account code on the controller:

```bash
sudo cat /var/lib/twt-cast/setup.code
```

With the APT source, run `sudo apt update` followed by `sudo apt upgrade`. After a controller upgrade, restart the service if you use it with `sudo systemctl restart twt-cast-server.service`. The package scripts stop it during upgrades. Relaunch the client in its X11 session.

## Start the controller with Docker

You need a Linux x86-64 host, Docker Engine and the Docker Compose v2 plugin.
From an empty working folder:

```bash
git clone --branch v0.9.0-beta1 --depth 1 https://github.com/TWTCloud/twt-cast.git
cd twt-cast
docker compose -f compose/controller.yaml pull
docker compose -f compose/controller.yaml up -d
docker compose -f compose/controller.yaml logs --tail 20
```

On this machine, open **https://127.0.0.1:8780/setup**. The example publishes the port on the loopback interface only; it does not open the controller to the internet or the local network. The certificate is self-signed. Its fingerprint is in the logs: check it before you trust the certificate for this installation.

The first account is protected by a private code, to be read on this machine:

```bash
docker compose -f compose/controller.yaml exec twt-cast cat /var/lib/display-control/setup.code
```

Enter this code on the setup page and create your account. The file disappears once the account exists. Do not share the code. Public sign-up, SMTP, MQTT and the experimental relay stay off in this example.

The data, the certificate and the keys stay in the project’s named Docker volume. `docker compose -f compose/controller.yaml down` stops and removes the container but keeps this volume. **Do not add `--volumes` if you want to keep the data.** Before an update, stop the controller and back up the volume.

## Exact image and version

The Compose file uses the immutable reference directly:

```text
ghcr.io/twtcloud/twt-cast@sha256:76cb77ef43eb196757ab334f1989c5eb1483ea0066725144ce8b707fe53b1ed0
```

The `v0.9.0-beta1` tag points to this same `linux/amd64` manifest. The image and the pre-release Debian archives come from commit [`3124c31`](https://github.com/TWTCloud/twt-cast/commit/3124c3108982d1d4a06ec618192d9e0a76d08eb2); the application code is identical under the Git tag `v0.9.0-beta1`.

## Install a display agent with Docker

The same image contains the agent, selected with `DISPLAY_ROLE=client`, and the combined mode, `both`. The [full Compose file](../compose/compose.yaml) is meant for a Linux machine with an **X11** session and a display; it mounts the X11 socket and the Xauthority file. The [example file (comments mostly in French)](../.env.example) describes the addresses, the outputs and the pairing.

From the root of the repository, copy `.env.example` to `.env`, protect this file with `chmod 600 .env`, then adapt it, in particular the controller address, the agent identity, the outputs, Xauthority, the UID/GID and an absolute data path that this user can access. The display also needs two security profiles, provided in `compose/kiosk`. On a Debian 13 host with AppArmor:

```bash
sudo apparmor_parser -r -W compose/kiosk/twt-cast-kiosk
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml config --quiet
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml pull
docker compose --env-file .env -f compose/compose.yaml -f compose/kiosk-rust.yaml up -d
```

The controller alone does not show anything on a display: [pair the display first](operations.en.md#discovery-and-pairing-on-the-local-network).

## Display language

0.9.0-beta1 shows its messages in French only. From the next version, `DISPLAY_LANGUAGE` sets the language of the agent’s messages, including the pairing code screen: `fr`, the default, or `en`.

- **Docker**: add `DISPLAY_LANGUAGE=en` to the `.env` file, then run the `up -d` command again.
- **Debian package**: run `DISPLAY_LANGUAGE=en twt-cast-client`, or set the variable in the environment of the graphical session.

The web player follows the language of the browser: French or English, and French for any other language.

## Next steps

The [operations guide](operations.en.md) covers pairing, displays outside the local network, accounts, access from the internet, MQTT, restoring a backup and the commands.

## Sources and licences

[Public repository](https://github.com/TWTCloud/twt-cast). TWT Cast is licensed under [AGPL-3.0-only](../LICENSE); third-party components keep their own licences, described in the [notices](../THIRD_PARTY_NOTICES.md) and, for the Rust libraries, in the `THIRD_PARTY_RUST.txt` file of the pre-release.
