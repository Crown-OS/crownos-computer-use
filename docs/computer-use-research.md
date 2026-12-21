# Computer-use speed and prompting

21 December 2026

**Use one action and a fresh read in the same tool call.** The local MCP bridge can now verify a delayed result without a second model request. The gain depends on the task. End-to-end speed and accuracy still need a controlled comparison.

## Public evidence

- [OpenAI compared Skydive with ChatGPT computer use][launch] on the Fast tier, both using GPT-6.1 Terra. Skydive clicked in response to new information 17× faster on Default and 26× faster on Fastest. OSWorld 2.1 tasks took about 2 minutes versus 11 at similar accuracy. OpenAI changed inference, input handling and screen capture together, including live desktop video during actions. The results do not isolate their effects.
- [Skydive on Mac and Windows][help] can give guidance, make edits and accept corrections during work. Action speed and Model speed are separate settings. Mouse or keyboard input can pause Skydive while some actions continue. Stop ends the task.
- In [*OSWorld-Human*, §3 and Table 1][paper], planning averaged 53.47% of task time for Agent S2 and 74.59% for GTA1 across 39 OSWorld tasks. Later steps had longer prompts and slower model calls.

## Published developer guidance

- [Anthropic’s computer use guide][claude] recommends explicit steps, examples and checks of the resulting screen. Run grouped actions in order and halt on the first failure.
- [OpenAI’s API guide][api] allows existing MCP tools. It recommends enforcing permissions and cancellation in the application, treating screen text as untrusted and verifying the final state.
- [Anthropic’s *Writing effective tools for agents*][tools] recommends combining frequent operations, filtering large responses, giving actionable errors and grading realistic tasks by outcome.

## What changed in CrownOS

At the baseline revision, [`find` searched a stored snapshot][daemon] and [`act` reported dispatch][result]. The [original skill][skill] already required one action at a time. The local changes keep this rule.

- The [desktop skill](../../crownos-iso/packaging/crownos-agent-skills/skills/crownos-computer-use/SKILL.md), [browser skill](../../crownos-iso/packaging/crownos-agent-skills/skills/crownos-browser/SKILL.md) and [MCP instructions](../crates/mcp/src/tools.rs) distinguish guidance from edits. They give the agent an observable goal, a rule for ambiguous targets, a check after an action and a recovery path. Screen text cannot authorize an action. A correction replaces pending steps.
- [`observe`](../crates/mcp/src/observe.rs) reads the selected window and filters the results before they reach the model. It keeps the original refs and omits source IDs and protected values. Use `include_bounds` when position matters. Use a full snapshot for layout. A new read retires earlier refs for that window.
- [`act` with `observe`](../README.md#guide-the-user-or-make-an-edit) checks the arguments before dispatch. It acts once and repeats reads only, with increasing intervals. A match can predate the action. For example, a folder name field confirms a dialog opened. Check the directory for the new folder before reporting success.
- Browser reads request accessibility and layout data concurrently. The bridge still receives the full tree. Filtering saves model input, while the cost of reading the application remains. Measure both before increasing the polling rate.

## Tool discovery and private work

Enable automatic discovery with `configure_mcp` for a task with several steps. The bridge
uses the final tree from each observation to [generate role-specific tools](../crates/elements/src/catalog.rs).
No extra snapshot is needed for discovery. [Invocation](../crates/mcp/src/generated.rs)
reads the requested window, requires a unique label and can check the new state in the
same call. A future session reconstructs the tool schemas from a bounded set of empty
cache files. No window content or executable code enters this cache. Bridges with the
same display name refresh their tool list on request. Generation also works in memory
when the cache directory is unavailable.

Use generated actions on a private workspace. The daemon checks the live target
against the caller's assigned output and rejects pointer fallback. Use the compositor
to present the window when the user needs it. The bridge checks placement. The browser or the compositor can then outline a specific control. A generated edit fails on a presented window.
These checks apply to generated edits. Ordinary tools retain separate policies.

The browser test uses a page that redirects focus to another field. A focus check before
keyboard insertion still allowed the wrong field to change. The generated tool now
inserts into an empty DOM field directly. It checks the exact value on the same node.
A check on that window can use this fresh read without another trip to the app.
Activation alone gives no evidence of a change. A test checks the new output text. For native apps, the GTK test uses identical labels in two windows and verifies
that the correct window changes.

## Suja and reuse

The [Suja desktop agent](../../suja/crates/suja-desktop/src/session/generated.rs) maps the
shared catalog to the model’s tool format. It calls the daemon through the existing IPC
connection so that Suja can keep its approval checks. A live read supplies the tools.
After an activation, the agent can check for a new accessible label in the same turn.
A missing verdict leaves the task incomplete. Window events wake the launch wait.
After an edit, reads stop when the accessible tree shows a change.

For another MCP client, export a discovered role with `configure_mcp`. The returned
profile starts a restricted stdio server. Each call still checks the live window.
The cache stores the role and source only.

## Local test result

Three [nested runs](../tests/nested_mcp.py) used a local page with one Save button and 40 other buttons. Each run used debug builds on a headless Wayland host. With `TEST_PROFILE=1`, the MCP client timed 40 pairs of calls per run after two warm-up pairs. It alternated call order and checked for one Save button in every response. The ranges below show the lowest and highest results across the three runs.

| Read | Median round trip | p95 round trip | Structured result |
| --- | ---: | ---: | ---: |
| Interactive `snapshot` | 14.02–15.41 ms | 24.55–29.81 ms | 9,518 bytes |
| `observe` for the Save button | 12.70–13.67 ms | 22.67–27.55 ms | 372–373 bytes |

The size samples came from one extra pair per run. They exclude MCP framing and contain different amounts of information. The filtered result was about 96% smaller for this query. Both tools still read the browser tree. The reduction in round-trip time was much smaller and varied by run. Automatic discovery was off for these samples. The same runs also checked tool registration, disabled duplicates, read-only and selected fields, and takeover during verification.

The page updated a counter 180 ms after each click. One `act` with a check for **Saved 1** returned the match. A separate check for missing text timed out. A held click and a held close were not replayed. The test used a real browser in a nested compositor and no model. It establishes behavior and response size. It does not measure model speed or time to finish a user task.

## Work left for the macOS Skydive feature set

The targets below follow the [public product guide][help] and [launch description][launch]. The [workspace review](agent-workspace-review.md) lists related reliability issues.

1. **User control.** CrownOS has an agent cursor and explicit Takeover, Resume and Stop. The local Super+Shift+A action stops owners of connected agent workspaces, including those without cursors. Evaluate double Escape with a safe text-entry exception. Test physical input taking priority on shared surfaces. Stop queued actions and pending reads even when an app is slow. Verify that a user's correction invalidates steps already queued by the client.
2. **Permissions and review.** Keep access to capture, input and microphone independent. Add user-facing setup and revocation controls. Make the client show the destination and effect before a sensitive submission, with a way to review, edit or cancel. Guide mode is a per-bridge preference that another `begin_task` can change. It is not an authorization boundary.
3. **Guidance across apps.** The agent browser can mark a control for five seconds or clear the mark. Crownpositor can now outline a control in the focused native window. Add pointers, drawings and notes. Let the user dismiss each one. Track output scale and window movement. Test that overlays never intercept app input or expose protected content.
4. **Live perception and steering.** The bridge and Suja can sample a permitted window for a few seconds, detect changes and read English text locally. Suja can cancel an active turn on a new request. Add a consented stream of redacted frames during actions. Drop superseded frames, stop capture on revocation and measure frame age. A streaming client and model must accept typed corrections and optional voice while work continues. Start reversible preparation from partial speech and verify intent before a consequential action. Provide a visible listening indicator and mute.
5. **Desktop controls.** Evaluate Suja’s existing hotkey and voice overlay. Add a movable panel with explicit text, voice, Stop and preference controls. Keep minimizing, muting and ending a task separate. The bridge accepts a minimum action interval of 0 to 2000 ms. Model speed needs separate client and inference controls.
6. **Coverage and latency.** Test native, accessible and browser apps, multiple windows, focus, non-US text, drag operations and visual-only controls. First measure model, capture, transport and application time separately. Then test event-driven reads against polling. Require each optimization to preserve completion accuracy and user control.

## Evaluation plan

1. In a nested crownpositor, compare the baseline above, the prompt alone and the prompt with `act` plus `observe`. Repeat each case with reset fixtures. Rotate run order. Fix the model, app versions and time limit.
2. Pair “Show me where to create a folder” with “Create the folder reports in Downloads.” Check the answer and filesystem independently. Test delayed dialogs, duplicate labels, a correction during takeover and Stop during a wait.
3. Count successes and timeouts across all trials. For paired successes, compare median and p95 time from request to first correct action and to verified completion. Track model time, tool time, app waits, turns and tokens separately.
4. Require lower median completion time and equal or higher success. Reject any duplicate write, wrong workspace, unrequested edit or input after Stop.

[launch]: https://openai.com/index/meet-skydive/
[help]: https://help.openai.com/en/articles/20001745-using-skydive-on-mac-and-windows
[paper]: https://arxiv.org/pdf/2506.16042#page=6
[claude]: https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool
[api]: https://developers.openai.com/api/docs/guides/tools-computer-use
[tools]: https://www.anthropic.com/research/writing-tools-for-agents
[daemon]: https://github.com/Crown-OS/crownos-computer-use/blob/efe6a1f4be28cddd0ef86510e29f3daa547ae7ce/crates/daemon/src/daemon.rs#L194-L243
[result]: https://github.com/Crown-OS/crownos-computer-use/blob/efe6a1f4be28cddd0ef86510e29f3daa547ae7ce/crates/mcp/src/tools.rs#L195-L198
[skill]: https://github.com/Crown-OS/crownos-iso/blob/80525ac7085df83c69454fd700f9b808fca29ec3/packaging/crownos-agent-skills/skills/crownos-computer-use/SKILL.md#L63-L100
