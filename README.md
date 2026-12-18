# plexus-ardia

A Rust service for inspecting and controlling a dedicated [Ardia](https://ardia.dev/) browser over Plexus v2. Run it with Axon over stdio or mount the activation in an authenticated native host. It uses the [local control socket](https://github.com/ardia-browser/ardia/blob/v0.2.51/spec/control-socket.md) directly. It exposes 13 typed operations and opens no network listener.

## Use a prebuilt adapter

The [Linux x86-64 release](https://github.com/hypermemetic-ai/plexus-ardia/releases/tag/v0.1.0) provides a static adapter and a checksum. The browser and Axon are separate programs. Supply the path to an existing Ardia 0.2.51 executable. To fetch the verified browser from a source checkout, use `scripts/fetch-ardia` as shown below.

```sh
release=https://github.com/hypermemetic-ai/plexus-ardia/releases/download/v0.1.0
archive=plexus-ardia-0.1.0-x86_64-unknown-linux-musl.tar.gz
curl -fLO "$release/$archive"
curl -fLO "$release/$archive.sha256"
sha256sum -c "$archive.sha256"
tar -xzf "$archive"
cd plexus-ardia-0.1.0-x86_64-unknown-linux-musl
./plexus-ardia browser --binary /absolute/path/to/ardia
```

In a second terminal in the extracted directory, run `axon -j --run ./plexus-ardia ardia status`. For the examples below, use `service=./plexus-ardia` when running the prebuilt adapter.

## Try it on Linux

Build from a source checkout with Rust, a display and Axon on PATH. The tested combination is Ardia 0.2.51 for Linux x86-64, protocol 4 and Axon 0.1.1.

```sh
cargo build --locked --release
scripts/fetch-ardia
./target/release/plexus-ardia browser
```

Leave the browser running. In another terminal in this checkout, use these commands to inspect the interface and open a background tab.

```sh
service=./target/release/plexus-ardia
axon --run "$service" ardia
axon -j --run "$service" ardia status
axon -j --run "$service" ardia profiles list

tab=$(axon -j --run "$service --role operator" ardia tabs open \
  --url https://example.org/ | jq -er .tab)
axon -j --run "$service" ardia tabs list
axon -j --run "$service" ardia page snapshot --tab "$tab" --interactive true
```

`tabs open` returns the new id as soon as Ardia accepts it. Let the page load before using its controls. Each Axon invocation starts a short-lived adapter to the same browser. The default caller can read. The operator can also act. For example, with a reference from the latest snapshot of your test page, try the same action under each role.

```sh
reference=e3   # replace with the button reference from your snapshot
axon -j --run "$service" ardia page click --tab "$tab" --reference "$reference"
axon -j --run "$service --role operator" ardia page click --tab "$tab" --reference "$reference"
```

In the included inventory test, the reader gets `forbidden` and the button still says **Refresh**. The operator clicks it and the next delta reports **Updated**. Run `scripts/test-live` to replay that example on a private display.

## Operations

All routes start with `ardia`. Axon accepts the path as separate words. Use `axon --run "$service" ardia page type --help` to discover input flags and response types.

| Route | Access | Result or behavior |
| --- | --- | --- |
| `status` | Reader | Version, negotiated protocol, readiness, counts and active tab |
| `profiles list` | Reader | Profile ids, names and default flags |
| `tabs list` | Reader | Tabs, loading and focus state, optionally filtered by `--profile` |
| `tabs open` | Operator | New background tab for `--url` |
| `tabs close` | Operator | Close `--tab`, with `confirmation-required` for a prompt |
| `page snapshot` | Reader | Accessible elements and a generation for `--tab` |
| `page delta` | Reader | Changes to `--tab` since `--since`, or a replacement |
| `page screenshot` | Reader | Viewport dimensions and JPEG bytes, `--max-edge` from 64 to 2048 |
| `page navigate` | Operator | Visit `--url` in `--tab` |
| `page click` | Operator | Activate `--reference` in `--tab` |
| `page type` | Operator | Enter `--text` in `--reference` in `--tab`, with optional `--clear true` and `--submit true` |
| `events` | Reader | Stream tab openings, navigations and closures, optionally scoped by `--tab` or capped by `--limit` |
| `handoff` | Operator | Ask a person to take over `--tab` for `--reason` and wait up to `--seconds` |

```sh
axon -j --run "$service" ardia events --tab "$tab" --limit 2
axon --raw-field jpeg -o viewport.jpg --run "$service" ardia page screenshot --tab "$tab"
axon -j --run "$service --role operator" ardia handoff \
  --tab "$tab" --reason 'Review the order before continuing' --seconds 90
axon -j --run "$service --role operator" ardia tabs close --tab "$tab"
```

Run a watcher in its own terminal. It waits for future events. Interrupt it to release the subscription. Ardia can omit navigation notifications. Verify a resulting page with a snapshot or delta.

### Following page changes

```sh
generation=$(axon -j --run "$service" ardia page snapshot \
  --tab "$tab" --interactive true | jq -er .generation)
# After an action or a change made in the browser
axon -j --run "$service" ardia page delta \
  --tab "$tab" --interactive true --since "$generation"
```

Keep the same tab and options for each baseline. Update your saved generation after each response. Apply `added` and `changed` by reference and remove the ids in `removed`. If `replacement` is present, discard the previous list and use the new list, even when empty. Ardia can evict a baseline or require a replacement after navigation, a scope change or an oversized diff. Treat a missing control state as unknown. For example, the tested Linux engine sometimes omits checkbox state.

If `truncated` is true, request a fresh snapshot with `--interactive true` or increase `--max-refs` (default 400, range 1–2000) and `--max-text-bytes` (default 65536, range 1024–524288). Repeat the options on `delta`. A returned replacement respects these limits.

Action replies report `settled` separately from delivery. Refresh the observation after a navigation or a stale target. If a connection drops or a write times out, inspect the page before deciding whether to repeat the action. The service never automatically retries a write.

### Handoff and displays

In a windowed instance, Ardia shows a card on the tab and returns `done`, `cancelled`, `timeout` or `closed`. Wait for `done` before resuming work that needs human confirmation. `--focus false` leaves the window in place while showing the tab. The interval is 1–600 seconds with a default of 300.

For unattended work, the full browser can run on a private X11 display. The browser's `--background` mode has no visible window and can return `handoff-unavailable`. Chromium's `--headless=new` mode in the tested Linux release omits Ardia's control socket.

## Host configuration

The Linux launcher uses a private directory at `$XDG_DATA_HOME/plexus-ardia/browser` or `$HOME/.local/share/plexus-ardia/browser` and creates it with mode 0700. Give the browser and service the same absolute path when changing it. A running Ardia must allow program control. Leave personal browser directories separate.

| Command option | Environment | Meaning |
| --- | --- | --- |
| `--data-dir PATH` | `PLEXUS_ARDIA_DATA_DIR` | Assigned browser directory |
| `--role reader` or `--role operator` | `PLEXUS_ARDIA_ROLE` | Authority of the stdio client |
| `browser --binary FILE` | `PLEXUS_ARDIA_BIN` | Path to the Ardia browser executable |

A grant covers **all profiles and tabs in that directory**, including page contents, screenshots and URLs. Use a separate data directory per trust boundary. Stdio assumes the program launching the adapter is trusted. Anyone free to run commands as the browser's OS user can also select operator access or speak to Ardia directly. Do not let a remote caller choose the executable, environment, role or data directory. Keep credentials out of command arguments and use handoff for sensitive input.

The service checks the directory, socket and peer owner. It offers web navigation to HTTP(S) URLs without embedded credentials. Sites can still redirect or reach resources available to the browser. Use OS or network isolation for untrusted sites. There is no arbitrary method, DevTools, JavaScript or filesystem passthrough.

### Embedding in a native host

```rust
use plexus_ardia::{Access, Browser, Role, server};

let access = Access::default();
let service = server(Browser::new("/run/example/agent-browser"), access.clone());
access.grant("device-1", Role::Reader);
// Serve the verified principal with Arc::new(service).serve_as(channel, caller).
// A later host decision can grant interaction or withdraw the session.
access.grant("device-1", Role::Operator);
access.revoke("device-1");
```

Derive the principal from the authenticated connection. `server` starts with the host's in-memory assignments. Revoking or replacing a grant ends outstanding calls, including idle streams and handoffs. It cannot undo actions already delivered. A regrant permits fresh calls on the same connection. Each shared Browser instance limits simultaneous operations to 16 requests and 8 subscriptions, with an 8 MiB limit per socket frame.

To add Ardia to an existing server, use `plexus_ardia::mount(&mut service, browser)`. The host retains its own `authorize_grants` policy. Use `Role::allows` for the Ardia roles and a host `authorize_calls` lease to end in-flight operations on revocation. The standalone `server` function in `src/permissions.rs` shows both checks.

## Build and check

The release uses `plexus-rpc 0.12.0-rc.1` from crates.io. Run these commands from this repository with Rust and Cargo installed. The lockfile pins all five Plexus dependency versions.

```sh
cargo fetch --locked
cargo fmt -p plexus-ardia --check
cargo clippy --locked --no-deps --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
scripts/fetch-ardia
scripts/test-live
```

`scripts/fetch-ardia` verifies the SHA-256 of the [official Linux archive](https://github.com/ardia-browser/ardia/releases/tag/v0.2.51) and extracts it under `target/ardia`. It also accepts an existing archive path. It does not run the system installer. You can use `browser --binary FILE` to run a separately installed browser instead.

The Rust tests use Plexus connections and a local Unix socket peer. The live test uses Bubblewrap, Linux user namespaces, Xvfb, Python 3 and Axon. Set `XVFB_BIN` or `AXON_BIN` when those programs are outside PATH. The test also checks `target/test-tools/Xvfb`. It uses a temporary home, local HTTP fixture, isolated network and private display, and exits after both browser modes are checked.
