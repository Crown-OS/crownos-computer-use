# crownos-computer-use

The one process the CrownOS compositor trusts to see the desktop for AI agents and act on it.
Agents never touch Wayland themselves: they launch `crownos-computer-use mcp`, a stdio MCP server
that forwards to this daemon. The daemon reads accessible controls and invokes app actions under
the agent's name. It can also use an agent cursor when the compositor offers one.

Elements come from the best source each window has, in one shape, like Vercel's agent-desktop and
agent-browser: a CrownUI app's own semantic tree, AT-SPI for GTK, Qt, Electron and Chromium, or
the DOM of the agent browser. Every element carries a ref such as `@s7:e12` that dies with its
snapshot, so an agent that acts on a stale view is told to look again instead of clicking where
something else now is.

| Crate | Binary | What it is |
| --- | --- | --- |
| `crates/elements` → `crownos-ui-elements` | | the element record, refs, snapshots, `find` |
| `crates/protocol` → `crownos-computer-use-protocol` | | the crownos-ipc contract: windows, snapshots, actions, screenshots, events |
| `crates/sources` → `crownos-ui-sources` | | CrownUI over its MCP socket, AT-SPI, the agent browser over the DevTools pipe |
| `crates/windows` → `crownos-window-layer` | | the Wayland side: window list and control, injector, agent cursors, screenshots |
| `crates/daemon` | `crownos-computer-use` | the daemon, and `crownos-computer-use mcp` for agents |
| `crates/mcp` → `crownos-computer-use-mcp` | | the stdio MCP server as a library |
| `crates/events` | `crownos-events` | `crownos-events tail`: the daemon's events as JSON lines, for hooks |

## Use

```sh
crownos-computer-use                       # the daemon, one per session (the crownos-computer-use user service)
claude mcp add crownos -- crownos-computer-use mcp
crownos-events tail                        # window and focus events for hook scripts
```

Tools an agent gets: `begin_task`, `end_task`, `configure_mcp`, `list_windows`, `observe`, `snapshot`, `find`, `act`,
`type_secret`, `fill_login`, `read_image_text`, `watch_window`, `screenshot`, `focus`, `close`, `make_visible`, `make_hidden`,
`launch` (with `headless` the program opens on the agent's own workspace, out of the user's way),
`agent_workspace`, `open_url`. Text read from windows is returned under an `untrusted_content`
marker. Nothing is ever typed into an element that holds a secret, and each agent gets at most 20
actions a second.

The agent's name is `CROWNOS_AGENT_NAME` when it is set. Else it comes from the name that the MCP
client gives at `initialize`: `claude-code` is "Claude", `codex` is "Codex", `gemini-cli` is
"Gemini", `opencode` is "opencode", and another client is its own name with a capital letter. The
compositor gives each agent its colour. The agent is the parent process of `crownos-computer-use
mcp`, and the bridge tells the daemon its pid in `hello`.

## Guide the user or make an edit

`begin_task` accepts `mode` and `pace_ms`. The defaults are `operate` and 0.
In `guide` mode the MCP bridge permits reads, workspace lifecycle calls and temporary
outlines. It refuses edits, typing, window controls, launches and opening URLs.
A new `begin_task` replaces both settings. This is a bridge preference. The daemon
and compositor still enforce their own permissions. For slower demonstrations,
set a minimum interval of up to 2000 ms between actions. Reads have no added delay.

Use `observe` to read current elements. Combine exact `role`, ASCII case-insensitive
`name` and substring `text`. It includes status text by default. Set `interactive_only`
to limit the read to controls. The result includes up to `limit` elements (default 40,
maximum 100), the total match count, a truncation flag and elapsed time. Each read
retires old refs for that window. `find` searches the cached snapshot.

For example, request `{"window":"41","role":"button","name":"Save"}` with `observe`.
After checking the match, use its ref in `act`.

```json
{"ref":"@s7:e2","action":{"action":"click"},"observe":{"window":"41","name":"Saved","wait_ms":1500}}
```

The bridge sends the action once. It then reads the specified window immediately.
With a filter and `wait_ms` it repeats only the read, backing off from 60 to 500 ms.
The maximum polling budget is five seconds. An in-flight read or takeover can take
longer. Inspect `data.observation` to confirm the intended change. A timeout or
failed read after dispatch leaves the outcome uncertain. Never retry a write blindly.
Without `observe`, `act` returns its usual response.

For a visible agent browser tab, `{"action":"highlight"}` marks a referenced element
for five seconds without clicking. Use `{"action":"clear_highlight"}` to remove the
mark early. On a focused native window, Crownpositor can draw a temporary
outline around a control with known bounds. This requires version 2 of the
agent workspace protocol. An older compositor can refuse the request.

Use `read_image_text` for English text missing from the tree. Install the optional
`tesseract` and `tesseract-data-eng` packages for this tool. It reads a permitted
screenshot locally and returns up to 300 words with confidence scores and image
pixel boxes. These boxes are approximate and do not grant access to the control.
Use `watch_window` with `wait_ms` from 200 to 5000 for the first visual change
in one window. It returns timing and frame counts. Check the actual result
with a new read. An animation can also trigger this tool.

## Generate MCP tools from live controls

Start a task, then call `configure_mcp` with `{"action":"auto","enabled":true}`. This option
applies to this bridge until disabled or disconnected. Each completed `observe`, including a
check after an action, discovers supported controls in the tree it has already read.
The result lists tool names under `data.tools`, or `data.observation.tools` for a check.
Automatic discovery starts off. It takes no actions and starts no background monitoring.

For one window, use `{"action":"generate","window":"41"}` instead. This reads a fresh tree
and retires old refs. The bridge sends `notifications/tools/list_changed` when the catalog
changes. Read `tools/list` for the current schemas. If the client has a fixed tool list,
use `observe` and `act` or reconnect to load cached tools.

A tool name identifies a source and role. For example, `ui_atspi_button` can use this input.

```json
{"window":"41","name":"Apply","operation":"activate","observe":{"window":"41","role":"button","name":"Done","wait_ms":1500}}
```

- Every call reads the specified window again. It requires the source, role and one exact,
  case-sensitive accessible label. Use the current window ID and check the document or
  website first. The cache applies across apps and sites. It grants no permissions.
- `locate` is the default operation. The result gives a fresh ref and bounds relative to
  the native window or the browser viewport. Unknown bounds are null. Use
  `observe` with `include_bounds: true` for controls without generated tools.
- `activate` asks CrownUI, AT-SPI or the browser to activate the control. In the browser,
  only supported native controls qualify. A custom ARIA widget can require key or pointer
  events. Without a check, activation returns `dispatched: true` and `verified: false`.
  With a check, inspect `data.observation`. The match must show the intended change.
- Generated `type_text` takes a `text` argument. It requires an empty editable field.
  Browser insertion targets text, search, URL and telephone inputs and text areas directly.
  The bridge reads the same control again and checks the exact value. A same-window
  `observe` uses this read first. If verification fails, inspect the window before any
  further action. Never repeat the write on a timeout.
- Generated edits require the caller's private workspace and an unprotected control.
  There is no fallback to cursor input. Guide mode permits location and
  `highlight`. Existing `act` calls retain their separate input behavior.
- Use `make_visible` for a result or review the user needs to see. It checks the
  compositor's placement and reports `on_user_workspace`. This cannot tell whether a
  window is obscured. Other windows stay private. Use a fresh read after a move.

The bridge generates tools inside the running MCP server. It never runs code from the
window. The cache is under `$XDG_CACHE_HOME/crownos/computer-use/tools-v2/<agent>`.
The default cache root is `~/.cache`. The directory name is the agent display name
encoded in hex. Bridges with the same name share the catalog. This name grants no access.
Each empty file selects a built-in source and role. No labels, window IDs, field values,
commands or executable code go into the cache. If storage fails, generation continues
in memory and reports `persistent: false`.

Use `{"action":"list"}` to inspect the catalog and
`{"action":"remove","tool":"ui_atspi_button"}` to remove a tool. Other bridges check
for changes when they list, configure, discover or call generated tools. There is no
background watcher. Turn off automatic discovery to keep a later read from adding a tool
again. A cached tool can still locate a control when no private workspace is available.
In this case its edit operations fail.

### Reuse one generated tool in another client

Call `configure_mcp` with `{"action":"export","tool":"ui_browser_button"}` after
discovery. The returned `mcpServers` entry runs
`crownos-computer-use mcp --tool ui_browser_button`. The server permits this tool,
`begin_task`, `end_task`, `list_windows`, `observe`, `open_url` and `make_visible`.
It accepts only built-in definitions. The profile names a control type. Each
invocation still needs a live window and label. Removing a cache entry does
not revoke an exported profile. Export does not change any client settings.

[Suja](../suja/README.md#desktop-tasks) uses the same catalog and connects directly
to the daemon. See the [workspace review](docs/agent-workspace-review.md) for
remaining issues and the [research notes](docs/computer-use-research.md) for
prompting guidance and the local measurements.

## Emergency stop and takeover

With the updated Crownpositor, Super+Shift+A (`revoke-agents`) stops the owners of
all connected agent workspaces, even if they use only app tools. It revokes the
agent seats. Hidden windows stay private as finished work. Take Over moves them to the
user and removes the entry if no owner remains. At the workspace limit the compositor
uses an empty workspace or the active one. Resume preserves existing workspaces.
Older compositors can revoke cursors without sending Stop to cursorless agents.

## Each agent's own workspace

Each agent works on a workspace of its own, out of the user's sight, through
`crownos_agent_workspace_v1`. The daemon makes it at `begin_task`, or at the first `launch` with
`headless`, `open_url`, `make_hidden`, `agent_workspace` or pointer action. An agent that only
reads windows never gets one, and crownbar, which says hello with agent pid 0, never gets one.

- **Task tag.** `begin_task {title}` names the task in 2 to 4 words, such as "Edit website
  text". The user sees it as the workspace's tag. Without `begin_task` the tag is the agent's
  name. `end_task` tells the compositor that the task is complete. The workspace stays with its
  windows.
- **Programs and pages.** `launch` with `headless` sets `WORKSPACE=agent-<n>`. `open_url` opens
  each page in a new window of the agent browser and moves that window to the agent's workspace.
  `make_hidden` moves a window there. The daemon checks the target output before
  acting on an agent window. A refused private workspace returns an error.
  An ambiguous browser window or unconfirmed move also returns an error. Inspect
  `list_windows` before retrying because the browser may have opened the page.
- **Cursor.** The agent's cursor is made at its first pointer action, with `create_cursor_in`,
  and works only in the agent's workspace. Each new `wl_seat` takes the input away from GPUI
  apps, so an agent that never points makes none.
- **Glow.** For each action on a window (`act`, `type_secret`, `fill_login`, `focus`, `close`)
  the daemon sends `acting_on`, so a screen of the user that shows the window glows in the
  agent's colour.
- **Takeover (pause).** When the user clicks Takeover, the compositor revokes the agent's cursor
  and sends `paused`. From then on the daemon does nothing for the agent: `act`, `type_secret`
  and `fill_login` answer `Paused`, and `snapshot`, `find`, `screenshot`, `focus`, `close`,
  `make_visible`, `make_hidden`, `launch`, `open_url` and `begin_task` fail with the
  `error_code::PAUSED` error. The MCP bridge checks `pause_state` once a second.
  After Resume, the bridge asks for a new read. It does not replay held requests.
  The daemon also rejects refs that predate the handover.
- **Resume.** After `resumed` the agent continues in the same workspace and gets a new cursor
  at its next pointer action.
- **Stop.** After `stopped` each of those calls answers `Stopped` (or the `error_code::STOPPED`
  error) with "The user stopped this task. Tell the user what you finished and what is left."
  The agent stops and reports. Its next `begin_task` starts a new task in a new workspace.
- **Close.** After `closed` the daemon forgets the workspace. The next request that needs one
  makes a new one.
- **Leave.** When the agent disconnects, the daemon destroys its workspace object, and the
  compositor keeps the workspace as finished.

`pause_state {agent_pid}` tells the agent hooks whether an agent may go on. When several
connections have the same agent pid, a paused one wins. An unknown pid is `Running`.

Input never goes to the user's pointer after the compositor revoked an agent cursor: the window
layer drops input for a revoked cursor, and when the compositor refuses a new cursor the action
fails. When the user revokes an agent's cursor, its pointer actions answer `Stopped` until its
next task.

`type_secret {ref, name}` and `fill_login {username_ref, password_ref, username_name,
password_name}` type stored secrets by name. `type_secret` types only into a secure (password)
element. `fill_login` needs a plain element for the user name and a secure element for the
password, in the same window, and sends one request: the user name, Tab, then the password,
with one confirmation.

For a browser tab the daemon brings the tab to the front, finds the one window of the agent
browser process whose title is exactly `<tab title> - <browser name>`, focuses it through the
compositor, checks in the page that the element has the focus (`document.hasFocus()` and
`activeElement`), and checks the window again. A background tab, a title that only starts the
same, another browser process or two windows with the same title give `focus changed`, and
nothing is typed. The daemon then asks crownos-secretsd (`type_into` or `fill_login`) with the
window, its app id and the page origin. The compositor shows its own confirmation and types
through text-input. Chromium 153 sends the text-input password purpose on Wayland without
extra flags, so the agent browser needs none.

The daemon never holds a value. The result says only what happened (`typed`, `denied`, `focus
changed`, `timed out` …) and the page origin after the request, so the agent can see a redirect.
Each field a secret goes into is remembered before the request is sent, under its tab and its
toplevel, until the page navigates, also when the field leaves the document (another window's field:
until the window closes). Meanwhile screenshots of the tab and the toplevel are refused,
snapshots and `find` of the tab hide the field's value and text even when the page reveals a
password, and snapshots and `find` of the toplevel through another view are refused. The
secrets' bindings must name `exe:/usr/bin/crownos-computer-use` as an agent, and crownos-secretsd
takes typing requests only from the installed, root-owned computer-use daemon.

## What the compositor must allow

crownpositor shows `crownos_window_control_v1`, `crownos_agent_cursor_v1`,
`crownos_agent_workspace_v1` and the context protocol only to clients whose executable is listed
in `~/.config/crownos/agents.ron` under
`trusted_executables`. The defaults cover the installed paths, `/usr/bin/crownos-computer-use`
among them. For a development build add the path of your `target/debug/crownos-computer-use`
there; the compositor reloads the file live. Without the grant the daemon still runs on
`ext_foreign_toplevel_list_v1`: windows are listed by title and app id but carry no process or
placement, so only CrownUI apps and browser tabs can be read, and nothing can be moved.

The daemon gives each agent its own cursor through `crownos_agent_cursor_v1` when the compositor
offers it. Only a compositor without agent cursors gets the input through
`crownos_input_injector_v1` on the user's pointer. A compositor without
`crownos_agent_workspace_v1` puts every agent on the one shared agent output
(`WORKSPACE=headless`).

## Redaction for Suja's agents

The agents that Suja starts get every text and picture through crownos-redact. The user's own coding agents do not. A connection counts as Suja's when `/usr/bin/sujad` is an ancestor of its process, so an agent cannot leave the redaction by starting a new bridge.

- Window titles, snapshot elements and `find` results have each secret replaced by `<secret:NAME>` when the vault knows the value, else by `<secret>`.
- In a screenshot, the boxes of the elements that show a secret get an opaque fill.
- A window whose title names a secret file, such as `.env`, is not shown to these agents.
- A window with no readable text cannot be checked, so its screenshot is refused. OCR uses the same capture check.
- A browser tab that shows a secret is refused as a picture. Its snapshot still works.
- When the secrets daemon cannot match secrets (it is locked or not running), these agents get an error and nothing else.

Debug builds also redact for the descendants of the executables in `CROWNOS_COMPUTER_USE_DEBUG_REDACTED_ANCESTORS` (separated by `:`), for tests.

## The agent browser

The daemon drives the browser chosen at install time (Brave, Google Chrome or Chromium) on a profile
of its own, `$XDG_DATA_HOME/crownos/agent-browser/<browser>`, through `--remote-debugging-pipe`. It
reads the choice from `/etc/crownos/setup.ron` each time it launches the browser; without that file
the daemon uses Chromium. While the chosen Chromium-based browser is not installed yet, the daemon
falls back to Chromium. Firefox cannot be driven over the pipe: when it is the choice, the daemon
refuses to launch it and returns an error that names the playwright MCP server
(`crownos-setup playwright-mcp`). Chromium 136 and later ignore remote debugging on the default
profile, so the user's browser is never touched. Tabs appear in `list_windows` as
`browser:<target>`.

## Develop

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p crownos-ui-sources --example atspi_dump -- <pid>          # a GTK or Qt app's tree
cargo run -p crownos-ui-sources --example cdp_dump -- /tmp/profile https://example.com
```

Sibling CrownOS repositories are path dependencies one directory up, as everywhere in CrownOS.

### Nested MCP test

Use a Wayland host with a Chromium-based agent browser and Python 3. Build the
sibling compositor and its probe. Run from this repository.

```sh
(cd ../crownpositor && cargo build --bin compositor --example agent_workspace_probe)
cargo build --bin crownos-computer-use
python3 tests/nested_mcp.py target/debug/crownos-computer-use \
    ../crownpositor/target/debug/compositor \
    ../crownpositor/target/debug/examples/agent_workspace_probe
```

The test uses a temporary runtime directory, browser profile and local page.
It covers workspace placement, missing targets, guidance, takeover, filtered reads
and delayed verification. It prints the sizes of two structured responses. It also
checks registration, cache reuse and removal across bridges, memory-only operation,
a focus redirect, selected text, disabled controls, semantic input and presentation.

Set `TEST_OCR=1` for canvas text and frame changes. Use `TEST_NATIVE_GUIDE=1`
with `TEST_GTK=1` to check native guidance. For the Suja task, build
`cargo test -p suja-desktop --test tasks --no-run` in the Suja workspace and set
`TEST_SUJA` to the absolute path of the printed test executable.

Set `TEST_PROFILE=1` to time 40 pairs of interactive snapshots and filtered reads
after two warm-up pairs. The test alternates call order and checks that each response
contains one Save button. It reports median and p95 elapsed time at the MCP client.

Set `TEST_GTK=1` for the two-window AT-SPI test. It needs Python
GObject bindings, GTK 4, a D-Bus daemon and the accessibility service. It starts its
own session bus. Set `TEST_WORKSPACE_CONTROLS=1` with the updated probe and compositor
to test the emergency action over the nested control socket. A headless Wayland host
such as Cage with a headless wlroots backend works when the desktop does not repaint
the nested compositor.
