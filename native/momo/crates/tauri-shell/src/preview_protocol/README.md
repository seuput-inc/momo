# Private resource gateway

This module adapts the shell's custom-scheme responses (`sessions/protocol.rs`) to private HTTP. It never opens a caller-supplied file or dials another server. Its only resource backend is `sessions::protocol::open`. It does not replace native WKURLSchemeTask handling, the core's media registry (`fs/media.rs`, which `sessions/protocol_media.rs` serves `momo-media` from), the core's visual catalog (`visual.file`, which `sessions/protocol_visual.rs` serves `omp-visual` from), the Preview browser, or the host's navigation authorization.

## Installation and direct API

`Gateway::new()` allocates no browser and advertises no custom-scheme consumer. The host retains it in an `Arc`.

1. Initialize canonical sessions and call `protocol::declare_schemes` from the actual `app.init` declaration.
2. Await `reserve_app_media("app")` before the first app navigation. It binds only `127.0.0.1:0` and returns the fixed HTTP origin. Repeated calls return that same live origin.
3. Install the host's actual Preview URL mapper and Windows `momo-media` native callback. The callback validates its existing native label and current Registry identity, then returns an empty 302 with `app_media_url(partition, original)` as Location. Add only the exact reserved app-media origin to the app's image and media CSP sources, never `connect-src` or wildcard loopback.
4. Acquire `protocol::install_gateway_consumer()` and pass its owned `GatewayConsumer` to `activate`. The gateway retains that canonical token until shutdown. Reservation alone is not successful scheme registration.
5. Register the original custom schemes through the existing canonical session operations. Both mapping and each actual request still require `handles_scheme`; `protocol::open` checks it again.
6. C awaits `reserve_preview_partition(partition)` before creating that canonical Chromium BrowserContext or its metadata page. It retains the returned `PreviewTransport` and applies only its `proxy_bypass_rule`, after `<-loopback>`, without replacing the context or resetting cookies. Mapping refuses an unreserved Preview partition.
7. Before stopping the Tokio runtime, await `shutdown()`. It cancels listeners, joins their request tasks, drops response Bodies and withdraws the installed-consumer token. A cancelled shutdown retains join ownership for the next call.

| Method | Effect |
| --- | --- |
| `reserve_preview_partition(partition).await` | Reserves one IPv4 listener and fresh 256-bit namespace for this canonical partition; returns the same receipt on repeated live reservations |
| `map_url(partition, original).await` | `Some(mapped)` for a registered hierarchical custom URL, `None` for ordinary engine URLs, or an explicit error |
| `original_url(partition, mapped).await` | Restores the original URL before navigation approval or outward metadata; wrong-partition, forged or retired gateway URLs fail closed |
| `is_gateway_origin(url).await` | Identifies reserved transport endpoints; a caller must not treat an unrecognized internal endpoint as ordinary external HTTP |
| `app_media_url(partition, original).await` | Creates a signed resource capability for a registered original `momo-media://stream/...` URL in the canonical app session |
| `shutdown().await` | Cancels every listener and joins all request tasks; cancellation and concurrent retries retain the original stopping resources |

Preview URLs use distinct HTTP origins for each original scheme, authority and canonical partition. One listener is reserved per canonical partition before context creation. Its random 256-bit namespace uses two 32-hex DNS labels under `.localhost`. Each original origin receives a different HMAC-SHA256 hostname under that namespace, on the same assigned port. The signing key is separate from the namespace. The receipt's exact proxy rule is `*.<namespace32>.<namespace32>.localhost:<port>`, not a wildcard over localhost or ports. Unknown full Host names, ports and unmapped capabilities are rejected before Node is called.

`PreviewTransport` is cloneable, exposes `proxy_bypass_rule: String`, and holds only a private weak reference to the actual listener. `is_live()` reads its real actor liveness. Dropping a receipt does not close a context or keep a listener alive. Preview partitions live until the actual Browser shuts down; the host then joins Gateway shutdown. There is no independent partition-disposal API.

Both Preview mapping and actual HTTP admission consume C's `sessions::preview::protected_transport(partition)` receipt. They compare its private weak identity with the real listener configuration and its exact rule, not only a public policy string. C returns that receipt only after the same canonical BrowserContext was successfully created with an explicit proxy server and private bypass. Chromium ignores `proxyBypassList` without `proxyServer`; a live listener or registered scheme alone is not proof of protection. Registration may precede proxy setup, but usable mapping cannot. No system-proxy mode is changed to DIRECT.

The original path, query and fragment remain in their normal positions. Relative and root-relative asset paths stay on their own mapped origin, and the existing response CSP `'self'` does not merge unrelated visuals. No HTML or JavaScript is rewritten.

App media uses the one fixed literal-IP origin. Each URL contains an HMAC-SHA256 capability, generated with a random 256-bit per-gateway key and bound to the canonical app partition and entire original resource URL. Verification is constant-time. There is no second media-owner table, stored response body, or independent expiry rule. Every GET or HEAD still reaches `protocol::open`, which serves `momo-media` from the core's registry, so a released token (`fs:media-release`, `fs.media.releaseOwner`) returns the core's real 404. Reload expiry is not claimed.

## Stream and HTTP boundary

The listener validates its exact Host and capability before resource admission. Requests carry the captured canonical partition, original scheme and original URL to the scheme's module. Range and conditional representation headers survive; cookies, authorization, proxy headers, Host, Origin, Referer and browser security headers do not cross that boundary. App media accepts only GET and HEAD with no request body.

Responses preserve status, safe representation headers, CSP, content type, Content-Range, Content-Length and HEAD semantics. Set-Cookie, authentication and hop-by-hop headers are removed. The gateway sets `Referrer-Policy: no-referrer` rather than forwarding the backend's referrer policy. Unknown response lengths use real chunked HTTP framing. An error never writes a successful chunked terminator.

`Body.next()` returns an owned `Chunk`. The HTTP writer retains each Chunk through all writes and flush for that chunk, drops it, and only then pulls another. It never clones or collects a media response. TCP backpressure and the producer's bounded queue (`momo-media`: 16 slots of 64 KiB, `sessions/protocol_media.rs`) bound pending response memory. Disconnect, request abandonment and shutdown drop the Body, which stops the producer.

The module bounds concurrent connections at 64, live Preview partition listeners at 1024, live original-origin mappings at 1024 through owned routing slots, request headers at 32 KiB and 128 fields, request upload bodies at 1 MiB, and original custom URLs at 8192 bytes. These request-upload and origin limits are explicit; they are not limits on streamed media response size. Each socket serves one request with `Connection: close`. Chunked uploads and Expect negotiation are rejected, not silently reinterpreted.

## Integration evidence and remaining gates

Both custom schemes are the shell's own (#347 `momo-media`, #362 `omp-visual`): `sessions::protocol::open` answers them from the core (`fs.media.open`, `visual.file`) and no request reaches Node. The ignored isolated-process proof that drove this gateway through a Node fixture (`tests.rs`, `node-fixture.mjs`: Node's `serveProtocolRequests`, its credit window and its wire cancels) was retired with that relay. Its gateway cases (Range 206, HEAD, capability tampering, origin separation, the protected BrowserContext's page load, close retries and port release) need a fixture over a running momo-core before they can run again; until then they are unexecuted here, as are fixed/system proxy routing beyond an explicit fixture and Windows WebView2 302/Range/first-byte behavior. The listener binds IPv4 only as requested; `.localhost` IPv6-to-IPv4 connection behavior must succeed through the actual browser, not an IP override. This module does not change DNS, system proxy settings or browser flags. The namespace receipt supplies an exact transport exception before context creation. System-proxy contexts without C's actual protected receipt fail closed rather than assuming a bypass. This module alone is not generic custom-URL, cookie/storage-origin, native UI or whole-app parity.

Chromium source: [`TargetHandler::CreateBrowserContext`](https://raw.githubusercontent.com/chromium/chromium/main/content/browser/devtools/protocol/target_handler.cc), where the bypass parser is inside the `proxyServer` branch.

Direct dependencies used here are `httparse` 1.10.1, `hmac` 0.12, existing `sha2`, `getrandom`, `url` and Tokio `net`, `io-util`, `rt`, `macros`, `sync` and `time`. Main owns Cargo and lock changes.
