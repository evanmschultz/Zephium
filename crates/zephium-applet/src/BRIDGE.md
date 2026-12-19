# The applet bridge: what an applet's page may ask

`window.appletHost` in the main frame of an `applet://<name>/` document on Zephium for iPhone and
iPad. The code is `calls.rs` (the calls and the door script), `connections.rs` (outside AI
connections), `connections/usage.rs` (their daily caps), `net.rs` (the HTTPS), `wire.rs` (signatures) and `../app/applet_host.rs` (the glue).
This file is the contract; change it with the code.

Every member returns a promise. A refused call rejects with an `Error` whose `message` is one of
the strings given here (or, for a call that does not parse, `bad arguments: <serde's words>`).

## Every call

- At most 256 calls of one document wait at once (`too many host calls are waiting`).
- Each document may make 256 calls at once and 128 a second after that, together
  (`too many host calls at once; try again shortly`).
- `request` and a blob fetched from the server share four slots in the whole app; a non-streamed
  `connections.request` has four slots of its own, so slow outside answers never hold up the
  applet's own server (`too many requests are running; try again shortly`, for either).
- A message is at most 14 MiB (`the call is too large`), except `blobs.put` (a 32 MiB blob as
  base64) and `request` and `connections.request` (a 13 MiB body as base64 and 64 KiB more).
- A reply reaches only the document that made the call; a new document of the same tab never gets
  an older one's replies or stream events.

## Existing calls, unchanged

`log.append`, `log.since`, `blobs.put`, `blobs.get`, `kv.get`, `kv.set`, `kv.delete`,
`sync.status`, `sync.now` and the `applet-sync` event are as `calls.rs` describes.

## request: binary answers, binary uploads and signatures

```ts
appletHost.request({
  method: "GET" | "HEAD" | "POST" | "PUT" | "DELETE", // any letter case
  path: string,            // "/api/...", at most 2048 characters
  headers?: { "content-type"?: string, "accept"?: string },
  body?: string | Uint8Array | ArrayBuffer | ArrayBufferView | Blob,
  bodyBase64?: string,     // bytes, standard base64 with padding
  binary?: boolean,        // default false
}): Promise<{
  status: number,
  headers: { "content-type"?: string, "location"?: string, "content-disposition"?: string },
  body: string,
  bodyBase64?: string,
}>
```

Request:

- Only to the applet's own server (the `base` of its pairing), only under `/api/`. The path is
  plain URL characters (`A-Z a-z 0-9 - . _ ~ ! $ & ' ( ) * + , ; = : @ / ? %`), with no `..`, no
  `//`, and no `%2e`, `%2f` or `%5c` (any case) before the `?`. Else
  `request: path must be a plain path under /api/ on the applet's own server`.
- Method: else `request: method must be GET, HEAD, POST, PUT or DELETE`.
- Headers: only `content-type` and `accept` (any case; sent lower case), each at most 256 printable
  ASCII characters. Else `request: the header <name> is not allowed` or
  `request: the header <name> is not plain`. Zephium adds `Host`, `Content-Length`,
  `Connection: close`, `Accept-Encoding: identity` and the four signature headers below; it sets
  no cookie and no `Content-Type` of its own.
- Body: `body` as text (sent as UTF-8), or bytes. Bytes given as `body` (a `Uint8Array`,
  `ArrayBuffer`, other typed array or `Blob`) are turned into `bodyBase64` by the door script; a
  page may also give `bodyBase64` itself. At most 13 MiB (13,631,488 bytes) after decoding.
  Refusals: `request: give body or bodyBase64, not both`, `request: bodyBase64 does not read`,
  `request: the body is larger than 13 MB`.

Answer:

- A redirect is answered as it is (with `location`), never followed. At most 16 MiB
  (16,777,216 bytes) of body, in at most 60 seconds. The answer to `HEAD` has no body, whatever
  its `content-length` says.
- `headers` holds only `content-type`, `location` and `content-disposition`, each only when the
  server sent it exactly once.
- When the body is UTF-8 and `binary` is not true: `{status, headers, body}` with the text, and
  no `bodyBase64` key, exactly as before.
- When the body is not valid UTF-8, or `binary: true`: `body` is `""` and `bodyBase64` holds the
  bytes (standard base64 with padding). An empty body with `binary: true` is
  `{body: "", bodyBase64: ""}`.
- Network failures reject with the words of `net::NetError`:
  `the applet's server cannot be reached; check that Tailscale is on`,
  `a secure connection to the applet's server could not be made`,
  `the applet's server took too long to answer`,
  `the applet's server sent an answer larger than allowed`,
  `the applet's server sent an answer this Zephium cannot read`,
  `the connection to the applet's server broke`.

Signatures. Every `request` is signed with this device's pairing secret exactly as the `/sync/`
requests are (`wire::sign_headers`, zephium-sync's `auth::sign`):

| Header        | Value                                                                                                                                                  |
| ------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `x-zs-device` | the device id of the pairing (16 bytes, unpadded base64url)                                                                                            |
| `x-zs-ts`     | Unix seconds, decimal                                                                                                                                  |
| `x-zs-nonce`  | 16 fresh random bytes, unpadded base64url (22 characters), new for every request                                                                       |
| `x-zs-sig`    | unpadded base64url of HMAC-SHA256, keyed by the 32 secret bytes, over `METHOD\n<target>\n<ts>\n<nonce>\n<lower-case hex of SHA-256 of the body bytes>` |

`METHOD` is the upper-case method sent; `<target>` is the path and query exactly as sent (the
page's `path`); the body is the exact bytes sent (empty for none). A page cannot set or see any
`x-zs-*` header. The server may check these as it checks `/sync/` (a known device, a time within
two minutes, a nonce not seen before) and so tell this device's page from anyone else on the
tailnet; a server that ignores them answers as before. The answer to a `request` is not expected
to be signed and is not checked.

## connections: outside AI connections

So an applet can reach an OpenAI-compatible API when its own server (the Mac) is off. The owner
adds, changes and removes connections in Settings › Applets, under the applet. Each is
`{name, base, key}`, with two daily caps ([Daily caps](#daily-caps)):

- `name`: a lower-case letter, then up to 31 lower-case letters, digits or `-`.
- `base`: `https://<domain>[:port][/prefix]`, at most 512 characters; a domain name, not an IP
  address; no login, `?` or `#`; the prefix of `A-Z a-z 0-9 - . _ ~ /` with no `..`, `//` or
  `%`; a trailing `/` is dropped. For example `https://api.openai.com/v1`.
- `key`: one line of 1 to 4096 printable characters, no spaces. Kept in the iOS Keychain on this
  device only (service `app.zephium.applet-connection`, account `<applet>/<name>`, readable after
  the first unlock, never synced or restored to another device). The page never sees it.

An applet has at most 8 connections. Removing the applet removes its connections and every
Keychain item under `<applet>/`, found by searching the Keychain, not by the kept list, so a
damaged list leaves no key behind. At each launch Zephium removes the keys of applets no longer
added (items outlive deleting the app, and a removal that failed halfway). Pairing the applet
again with another server removes its connections and keys first: the new server's page must not
use keys given to the old one's. If they cannot all be removed, the applet is not moved, stays
with its old server, and the pairing ends with a notice that starts
`The applet was not moved: its AI connection keys could not all be removed`.

### connections.list

```ts
appletHost.connections.list(): Promise<Array<{ name: string, host: string }>>
```

`host` is the base's domain, with `:port` when it is not 443. No key, no path. Ordered by name.
`the list of connections cannot be read` when the kept list is damaged.

### connections.request

```ts
appletHost.connections.request({
  connection: string,          // a name from list()
  method: "GET" | "HEAD" | "POST" | "PUT" | "DELETE",
  path: string,                // relative to the base, such as "chat/completions"
  headers?: Record<string, string>,
  body?: string | Uint8Array | ArrayBuffer | ArrayBufferView | Blob,
  bodyBase64?: string,
  stream?: boolean,            // default false
  binary?: boolean,            // default false
}): Promise<
  | { status: number, headers: AnswerHeaders, body: string, bodyBase64?: string } // stream false
  | { status: number, headers: AnswerHeaders, streamId: number }                 // stream true
>
// AnswerHeaders: { "content-type"?, "retry-after"?, "x-request-id"?, "location"? }
```

Request:

- The target is the base's prefix, `/`, and `path`: `{connection: "openai", path:
"chat/completions"}` with base `https://api.openai.com/v1` is `POST /v1/chat/completions` on
  `api.openai.com`. One leading `/` in `path` is allowed and means the same. The path is plain URL
  characters as for `request`, at most 2048, with no `..`, no `//`, no encoded dot or separator,
  and no `:` in its first segment (no scheme, no host). Else
  `connections.request: path must be a plain relative API path, such as chat/completions`.
- `connection`: a name as above, else `connections.request: connection must be the name of a
connection`; one this applet has, else `connections.request: no connection is named <name>`;
  with a key, else `connections.request: the key of <name> is missing; set it again in Settings`.
- Method: else `connections.request: method must be GET, HEAD, POST, PUT or DELETE`.
- Headers: only `content-type`, `accept`, `openai-organization`, `openai-project`, `openai-beta`,
  `http-referer` and `x-title`, each at most 256 printable ASCII characters.
  `authorization`, `proxy-authorization`, `cookie` and every `x-zs-*` are refused with
  `connections.request: the header <name> is set by Zephium`; any other with
  `connections.request: the header <name> is not allowed`; a bad value with
  `connections.request: the header <name> is not plain`.
- Zephium adds `Authorization: Bearer <key>` and the transport headers of `request`; nothing
  else. Body as for `request` (13 MiB; `connections.request: give body or bodyBase64, not both`,
  `connections.request: bodyBase64 does not read`, `connections.request: the body is larger than
13 MB`).
- https only (rustls with the system's trust, HTTP/1.1, one request per connection), no
  redirect followed (a 3xx comes back with `location`), no cookie kept.
- Each applet may make 30 outside requests at once and one a second after that:
  `too many outside requests; try again shortly`.
- Each connection has daily caps (see [Daily caps](#daily-caps)). Over one the call rejects with
  `connections.request: this connection has used its tokens for today; the cap resets at midnight, this device's time`
  or
  `connections.request: this connection has made its requests for today; the cap resets at midnight, this device's time`.
  `connections.request: today's use could not be saved` when the count cannot be written; the
  request is then not sent.

Answer without `stream`: the same shape as `request`'s (`body`, or `body: ""` and `bodyBase64`
when not UTF-8 or `binary: true`), at most 16 MiB, in at most 300 seconds. `headers` holds only
`content-type`, `retry-after`, `x-request-id` and `location`, each when sent once. An error
status (401, 429, 500, ...) is an answer, not a rejection.

Network failures reject with:
`the connection's server cannot be reached`,
`a secure connection to the connection's server could not be made`,
`the connection's server took too long to answer`,
`the connection's server sent an answer larger than allowed`,
`the connection's server sent an answer this Zephium cannot read`,
`the connection to the connection's server broke`.

### Streaming

With `stream: true` the call settles once the answer's status line and headers are read:
`{status, headers, streamId}`. The body then arrives as DOM events on `window`:

```ts
window.addEventListener("applet-stream", (event) => {
  const d = event.detail;
  // { streamId: number, text: string, done: false }          a part (stream as text)
  // { streamId: number, chunkBase64: string, done: false }   a part (binary: true)
  // { streamId: number, done: true }                          the end
  // { streamId: number, done: true, error: string }           a failure or a cancel
});
```

- Events come after the call settles, in order, only to the document that made the call. Add the
  listener before calling and keep it for the stream's id; a listener added in the call's own
  `.then` also sees every event.
- Exactly one event with `done: true` ends each stream that settled with a `streamId`.
- Text: the bytes are read as UTF-8 and a character cut between two network reads waits for its
  end, so `text` never holds half a character. Parts do not follow server-sent event boundaries;
  the page splits `data:` lines itself. Bytes that are not UTF-8 end the stream with
  `the stream is not text; ask with binary: true`. With `binary: true` each part is
  `chunkBase64` (standard base64 with padding).
- A part holds what has arrived, at most 64 KiB. At most 30 events a second: parts that arrive
  faster are joined.
- Bounds: 16 MiB of body in all and 600 seconds from the request to the end. Over them the stream
  ends with `the connection's server sent an answer larger than allowed` or
  `the connection's server took too long to answer`; other failures with the words above.
- At most 4 streams are open in the whole app; a fifth call rejects with
  `too many streams are open; try again shortly`. A call queued from a document that has since
  gone, or whose tab has closed, rejects with `the page has moved on`.
- `appletHost.connections.cancel(streamId): Promise<boolean>` ends a stream of this document
  (`true`), or does nothing (`false`: unknown, ended, or another document's). A cancelled stream
  ends with `{done: true, error: "the stream was cancelled"}`.
- A stream also ends when its document goes (a navigation, a reload, the tab closing) and when
  the applet is removed or moved to another server; no event reaches a document that has gone.
  This holds from the moment the socket is connected, before the call settles: a stream ended
  during the TLS handshake, the upload or the wait for the answer's head stops at once, and its
  call rejects with `the stream was cancelled` (a document that has gone gets no reply). Only the
  name lookup (DNS) cannot be interrupted.

### Daily caps

The owner sets two caps for each connection in Settings › Applets, beside it: tokens a day
(default 2,000,000) and requests a day (default 2,000). `0` is no cap, and Settings says so in a
plain warning. At most 1,000,000,000,000 tokens and 10,000,000 requests.

- The day is this device's local day: both counts go back to 0 at local midnight, following the
  device's time zone as it is at the time.
- The counts are kept in the applet's folder on this device (`usage.json`, owner-only), survive a
  relaunch, are never synced and go when the applet is removed. Each device counts its own.
- A request is counted when it is admitted, just before it is sent (once it has a slot or a
  stream), so one whose answer never comes still counts. A refused one is not counted.
- Tokens are added when the answer has been read, whatever its status: for a whole answer, the
  JSON body's `usage`: its `total_tokens`, or, with no total (Anthropic), its `input_tokens`,
  cache input tokens and `output_tokens` added. The usage may sit at the top, in `response` or in
  `message`. For a stream, Zephium reads the `data:` lines that carry one as the parts pass: the
  last total, or the largest input and output counts seen. What the page receives is not changed.
  An answer without a usage object adds no tokens; the request still counts. For OpenAI chat
  streams, ask for usage with `stream_options: {include_usage: true}`. A stream cancelled before
  its usage arrives counts as a request only.
- A new request is refused once today's tokens are at or over the token cap, or today's requests
  are at the request cap. Tokens are known only after an answer, so requests sent together just
  under the cap may each end over it, and a stream already running is never cut.

### connections.usage

```ts
appletHost.connections.usage(name: string): Promise<{
  tokensToday: number,
  requestsToday: number,
  tokenCap: number,     // 0: no cap
  requestCap: number,   // 0: no cap
  resetsAt: number,     // epoch milliseconds of the next local midnight
}>
```

Refusals: `connections.usage: connection must be the name of a connection`,
`connections.usage: no connection is named <name>`, `the list of connections cannot be read`.

Example, an OpenAI-compatible chat completion:

```js
const [conn] = await appletHost.connections.list();
const head = await appletHost.connections.request({
  connection: conn.name,
  method: "POST",
  path: "chat/completions",
  stream: true,
  headers: { "content-type": "application/json", accept: "text/event-stream" },
  body: JSON.stringify({
    model: "gpt-4o-mini",
    stream: true,
    messages: [{ role: "user", content: "Hej" }],
  }),
});
// Events start only after the call settles, so this listener misses none.
const onPart = (e) => {
  if (e.detail.streamId !== head.streamId) return;
  if (e.detail.text) handle(e.detail.text); // join, split on "\n\n", read the "data: ..." lines
  if (e.detail.done) window.removeEventListener("applet-stream", onPart);
};
window.addEventListener("applet-stream", onPart);
```
