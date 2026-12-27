# Running it as a web server

This puts your memory at an address of your own, so that the Claude apps and all your machines can share it. It lets in one person: you.

```
Claude ──> Cloudflare Access ──> tunnel ──> memory server ──> memory file
           signs you in                     checks again
```

You need a domain on Cloudflare and a computer that stays on. The free Zero Trust plan is enough. The steps use `memory.example.com`, so put your own address in its place.

**This is experimental.** One server has run this way, on Kubernetes. These steps were written from it, and nobody has followed them from the beginning yet.

## The sign-in

Cloudflare Access signs you in, with its [Managed OAuth](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/managed-oauth/) turned on so that Claude can use it. One rule lets in one email address. The server then checks Access's signed token on every request: who signed it, which application it is for, when it expires, and that the email is yours. It can't be started without a sign-in.

- **Why this:** Cloudflare runs the sign-in, so there are no passwords here. Requests that aren't signed in never reach your network.
- **Why not an API key:** it never expires, and anyone who gets a copy can read everything.
- **Who can read it:** you, and Cloudflare, since requests pass through it unencrypted on its side.

## Steps

Do these in order, so that the address never works without a sign-in in front of it.

1. **Make the Access application.** Put your address and email in [access.json](access.json), then send it to Cloudflare with an API token that may edit Access applications. The answer holds the application's `aud`, which you need next.

   ```sh
   curl "https://api.cloudflare.com/client/v4/accounts/$ACCOUNT_ID/access/apps" \
     --header "Authorization: Bearer $CLOUDFLARE_API_TOKEN" --json @access.json
   ```

2. **Start the server.** `ACCESS_TEAM` is the first part of your team's address, `NAME.cloudflareaccess.com`.

   ```sh
   cargo install --locked --git https://github.com/colsephiroth/memory-graph --features server
   export ACCESS_TEAM=NAME ACCESS_AUDIENCE=THE_AUD ACCESS_OWNER=you@example.com
   memory-graph serve
   ```

   It listens on `127.0.0.1:8080`, where only the same computer can reach it. Use your system's own way to keep it running, such as systemd.

3. **Make the tunnel.** In the Cloudflare dashboard, go to **Networking > Tunnels** and create one on the same computer. Add a published application for `memory.example.com` with the service `http://localhost:8080`. Turn on **Protect with Access** before you save it.

4. **Check that strangers are turned away.** This has to print 401:

   ```sh
   curl -s -o /dev/null -w '%{http_code}\n' -X POST https://memory.example.com/mcp
   ```

5. **Connect Claude,** while the memory is still empty.
   - **Claude apps:** add `https://memory.example.com/mcp` as a custom connector and sign in. Then paste [instruction.md](instruction.md) into the projects or channels that should use it.
   - **Claude Code:** run the command below, then `/mcp` to sign in. This way hasn't been tried yet.

     ```sh
     claude mcp add -s user --transport http memory-graph https://memory.example.com/mcp
     ```

Claude asks you to sign in again every two weeks. That is the `336h` in `access.json`.

## In a container

`docker build -t memory-graph .` in the main folder builds an image with only the program in it. It keeps the memories in `/data`, listens on port 8080 and needs the same three `ACCESS_` settings. No ready-made image is published.

[kubernetes.yaml](kubernetes.yaml) is an example for Kubernetes, with its own tunnel, a network rule and a daily backup. There, the tunnel's service is `http://memory.memory.svc.cluster.local.:8080`. The server above runs on a file much like it, but this version hasn't been deployed.

## Backups

The server can stop at any moment without losing anything it reported as saved. That doesn't help if the disk breaks, so copy the memories somewhere else each day:

```sh
memory-graph backup-daily FOLDER
```

To go back to an earlier day, stop the server and restore into a new, empty folder. Then start the server with that folder:

```sh
memory-graph --dir NEW_FOLDER restore FOLDER/memory-2026-12-27.log
memory-graph --dir NEW_FOLDER serve
```

The tests restore backups, but nobody has done it on a running server yet.

`memory-graph forget m1 --yes` erases a memory for good. Copies of it stay in the backups until those are gone too.
