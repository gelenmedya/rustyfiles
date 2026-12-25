# PreviewProvider v1

A Windows [add-on](addons.md) can supply a still picture for local files in the right or bottom preview pane.
The host draws it and keeps the file information and controls. The add-on runs as the user, in its own process.
Tell users which files it reads and what it sends over the network.

## Declare file types

Put `preview-provider.json` beside `<id>.exe` at the top of the pinned zip. For example, a drawing viewer could ship this file.

```json
{"protocolMajor":1,"extensions":["dxf","dwg"]}
```

The declaration is UTF-8, at most 4 KiB, with 1–64 extensions of 1–32 lowercase ASCII letters or digits each.
The installer records a supported declaration in `installed.json`. No change to the catalogue format is needed.
The file cannot name a command, supply arguments or choose a server.

On the installed add-on's card, turn on **Use for file previews**. The switch starts off and shows which file types
the add-on will see. Choosing one provider replaces the previous choice. The choice stays on this PC through settings
imports and is omitted from exports. An update that changes or removes the declaration revokes the choice. Restoring the
earlier declaration does not re-enable it. **Disable preview add-on** in the add-on store works even when the catalogue
is unavailable. Version 1 providers run without a window, so their card has a switch in place of **Open**.

The host waits 100 ms for a single selection to settle. Moving the keyboard focus alone cannot send a file.
On Home, clicking a recent item selects it. The host skips folders, multiple selections, archive members,
network paths, reparse points and offline placeholders. File pickers and DirectLook keep their own previews.
A failure or unsupported reply returns the selection to the built-in preview. For playable media, Play starts
the built-in player. Stop returns to the supplied picture without requesting it again.

## Start a private session

The host starts the installed program with one argument, `preview-provider`. Read one UTF-8 JSON line from stdin.
The values below are placeholders. The host supplies a fresh session name (16 random bytes in hex), a secret
(32 random bytes in hex) and an absolute private directory for this session.

```json
{"protocolMajor":1,"session":"<session>","token":"<secret>","cacheDir":"C:\\...\\<session>"}
```

Bind only to `127.0.0.1` on an OS-assigned port. Write one JSON line to stdout, flush it and keep stdin open.

```json
{"protocolMajor":1,"session":"<session>","port":51345}
```

The host allows 3 seconds for startup and negotiation. Stop work and exit on stdin EOF. Never log the token or selected paths.
The host can reuse this session across panes and drops it when the provider is disabled, updated or removed, or the app exits.
Leave `cacheDir/.client` to the host. It holds this file open for the life of the session so another instance
can clear abandoned pictures at startup without touching an active session.

## Answer requests

Accept JSON-RPC 2.0 POSTs to `/rpc` with `Content-Type: application/json`. Verify the loopback Host and port and
`Authorization: Bearer <secret>` on every request. Reject browser origins. Use at most 64 KiB per request or reply.
Reply with HTTP 200 and JSON, echoing the request id. The host follows no redirects and uses no proxy.

```json
{"jsonrpc":"2.0","id":"call-1","method":"capabilities","params":{"protocolMajor":1}}
{"jsonrpc":"2.0","id":"call-1","result":{"protocolMajor":1,"version":"1.0.0","formats":["image/jpeg"]}}
```

The examples below show the `params` and `result` objects in that same envelope. Pane names and tickets are opaque strings.
Sequence and revision numbers are nonnegative integers up to 2^53 − 1.

| Method | Request params | Example result |
| --- | --- | --- |
| `preview.submit` | `{"pane":"2","seq":7,"ticket":"abc","path":"C:\\files\\part.dxf","mode":"static","formats":["image/jpeg"]}` | `{"accepted":true}` |
| `preview.wait` | `{"ticket":"abc","after":0,"waitMs":250}` | `{"ticket":"abc","seq":7,"rev":1,"state":"running","final":false}` |
| `preview.cancel` | `{"pane":"2","seq":7,"ticket":"abc"}` | `{"cancelled":true}` |

Accept the job promptly and render in the background. A larger sequence supersedes the old selection in that pane.
A wait may report `queued` or `running` without an artifact. The next wait carries the last revision in `after`.
Publish a finished file before returning `ready`, with a higher revision.

```json
{"ticket":"abc","seq":7,"rev":2,"state":"ready","final":true,"artifact":{"relativePath":"assets/abc/picture.jpg","format":"image/jpeg","width":800,"height":500}}
```

Write a single JPEG under `cacheDir/assets/`. Use a slash-separated ASCII path up to 512 bytes, ending in `.jpg`.
Each part may contain letters, digits, underscores, hyphens and interior dots. No links or empty parts.
The file limit is 16 MiB, each side 1–8192 pixels, at most 16,777,216 pixels total. Dimensions must match the JPEG.

Keep the file readable until cancellation. The host sends a best-effort cancel after reading the result, on deselection
or after an error. Release only that ticket. A failed job can return `state: "failed"` with `final: true`.
The host discards stale results and limits a preview attempt to about 8 seconds.

To try a provider, use the [local catalogue and isolated profile](addons.md#the-list-entry). Check the built-in picture before
opting in, switch quickly between supported and unsupported files, then disable the provider and check the built-in picture again.

For an automated round trip, use an empty absolute profile named `rf-preview-test-*`, a local one-entry catalogue
pointing to a trusted zip on disk and an absolute `RF_PREVIEW_SAMPLE` path. Run
`cargo test -p rf-app --lib a_local_package_can_supply_a_picture -- --ignored --test-threads=1`.
The test installs the add-on, requests a picture and removes the add-on.
