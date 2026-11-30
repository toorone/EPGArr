# EPGArr

EPGArr builds TV guides (XMLTV) for your media server: Emby, Plex, Jellyfin or any other program that reads XMLTV.

You give it the address of one or more guide sources. EPGArr downloads them on a schedule, fills in what is missing, and gives you a new address to use in your media server. It adds:

- **Channel logos** from tv-logos and iptv-org
- **Posters, age ratings and descriptions** from TMDB and TVmaze, and posters for sports matches from TheSportsDB
- **Star ratings** from IMDb
- **One main category** per programme, such as Movie, News or Sports

What your source already has is kept, apart from channel logos you replace yourself.

You manage everything in your browser: add guides, watch builds and lookups, browse the TV Guide, and look after users and backups. EPGArr runs as one Docker container, with nothing else to install.

## Install

The image is published on GitHub as `ghcr.io/toorone/epgarr:latest` (every push to `main` updates it).

```bash
docker pull ghcr.io/toorone/epgarr:latest
```

Make a folder for EPGArr with this `docker-compose.yml` in it, and start it:

```yaml
services:
  epgarr:
    image: ghcr.io/toorone/epgarr:latest
    container_name: epgarr
    restart: unless-stopped
    ports:
      - "8080:80"
    environment:
      - TZ=America/New_York   # your time zone
      - PUID=1000             # user that owns ./data (run "id" on the host)
      - PGID=1000             # group that owns ./data
    volumes:
      - ./data:/data          # database, users, backups, logs, guide files, logos
    logging:                  # Docker's own log (docker logs): at most 3 files of 10 MB
      driver: json-file
      options:
        max-size: "10m"
        max-file: "3"
```

```bash
docker compose up -d
```

Without Compose, the same in one command:

```bash
docker run -d --name epgarr --restart unless-stopped --log-opt max-size=10m --log-opt max-file=3 -p 8080:80 -e TZ=America/New_York -e PUID=1000 -e PGID=1000 -v "$PWD/data:/data" ghcr.io/toorone/epgarr:latest
```

Open `http://<server>:8080`, create your account, then add a guide on the **Guides** page and press **Build now**. Each guide's address (e.g. `http://<server>:8080/guides/us-locals.xml`, or `.xml.gz`) goes into your media server as an XMLTV guide source.

Everything that matters is in `./data`. The program runs as its own `epgarr` user with the ids you give in `PUID` and `PGID` (default 1000:1000), so the files in `./data` belong to you on the host. Run `id` on the host to see your ids.

## Sources

A guide's source is an http(s) address, or an `.xml` / `.gz` file you put in `./data/sources` (address: `/data/sources/guide.xml`). Addresses in your own network or on the server are refused, also after a redirect, unless **Allow LAN sources** is on in Settings › Advanced.

## Users

Settings › Users: **admins** can change everything; **viewers** only get the TV Guide (read-only, with a button to copy a guide's address for their media server).

## Update

```bash
docker compose pull
docker compose up -d
```

(Without Compose: `docker pull ghcr.io/toorone/epgarr:latest`, then remove the container and run the `docker run` line again.)

The database is upgraded automatically when the container starts. Your data in `./data` stays. Read [CHANGELOG.md](CHANGELOG.md) for what changed and anything to do when updating.

To build the image yourself instead: clone the repository and run `docker build -t ghcr.io/toorone/epgarr:latest .` in it.

## Behind a reverse proxy

Proxy to port 8080. Pass `Host` and `X-Forwarded-Proto` so the guide addresses shown in the pages use your public URL.

The pages update live over a WebSocket (`/api/live`). Most proxies pass it by themselves; in nginx add to the location:

```nginx
proxy_http_version 1.1;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection "upgrade";
proxy_read_timeout 1h;
```

Without it the pages still update, by asking every few seconds.

## Backups

Settings › Backups makes a backup every day and before every restore (settings, guides, overrides, users, custom logos; the newest 30 are kept in `./data/backups`). Download one to keep a copy elsewhere. Backup files contain your TMDB key and password hashes: keep them private.

## Logs and problems

- `docker logs epgarr`: the program (page requests are not logged; scheduled guide builds and background lookups are).
- Settings › Advanced › System checks: program, scheduler, data volume and connection tests.
- `./data/logs/`: logs of builds and tests started from the pages.

The program itself is described in [epg-loader/README.md](epg-loader/README.md). Every change is listed in [CHANGELOG.md](CHANGELOG.md).
