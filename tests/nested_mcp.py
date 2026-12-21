"""Run the real MCP bridge against an isolated nested CrownOS session and a local test page."""

import itertools
import json
import os
from pathlib import Path
import queue
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import quote


def wait_for(read):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        value = read()
        if value:
            return value
        time.sleep(0.05)
    raise TimeoutError("Nested session did not start")


class Connection:
    def __init__(self, process):
        self.process = process
        self.ids = itertools.count(1)
        self.notifications = []
        self.lines = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for line in self.process.stdout:
            self.lines.put(line.strip())

    def write(self, line):
        print(line, file=self.process.stdin, flush=True)

    def expect(self, expected):
        seen = []
        try:
            while (line := self.lines.get(timeout=20)) != expected:
                seen.append(line)
        except queue.Empty as error:
            raise AssertionError(f"Expected {expected}, saw {seen}") from error

    def send(self, method, params):
        request_id = next(self.ids)
        self.write(json.dumps(dict(jsonrpc="2.0", id=request_id, method=method, params=params)))
        return request_id

    def receive(self, request_id):
        while True:
            reply = json.loads(self.lines.get(timeout=30))
            if "method" in reply:
                self.notifications.append(reply["method"])
            if reply.get("id") == request_id:
                result = reply["result"]
                return result.get("structuredContent", result)

    def tool(self, name, arguments):
        return self.send("tools/call", dict(name=name, arguments=arguments))

    def call(self, tool_name, **arguments):
        return self.receive(self.tool(tool_name, arguments))

    def tools(self):
        return {item["name"] for item in self.receive(self.send("tools/list", {}))["tools"]}


def profile_reads(agent, window):
    calls = [
        ("snapshot", dict(window=window, interactive_only=True)),
        ("observe", dict(window=window, role="button", name="Save")),
    ]
    samples = {name: [] for name, _ in calls}
    for trial in range(42):
        for name, arguments in calls:
            start = time.perf_counter_ns()
            result = agent.call(name, **arguments)
            elapsed = (time.perf_counter_ns() - start) / 1_000_000
            controls = result["data"]["elements"]
            assert sum(c["name"] == "Save" and c["role"] == "button" for c in controls) == 1
            if trial >= 2:
                samples[name].append(elapsed)
        calls.reverse()
    for name, times in samples.items():
        print(f"{name} round trip ({len(times)} samples) median {statistics.median(times):.2f} ms, "
              f"p95 {sorted(times)[len(times) * 95 // 100 - 1]:.2f} ms")


def check_browser(agent, control, workspace):
    markup = """<title>CrownOS test</title><button onclick="
      window.count = (window.count || 0) + 1;
      setTimeout(() => document.querySelector('output').textContent = 'Saved ' + window.count, 180)
    ">Save</button><output>Draft</output>"""
    markup += "".join(f"<button>Item {i}</button>" for i in range(40))
    page = agent.call("open_url", url="data:text/html," + quote(markup))
    assert "data" in page, page
    window = page["data"]["window"]["identifier"]

    def save_ref():
        result = agent.call("observe", window=window, role="button", name="Save", wait_ms=1500)
        assert result["untrusted_content"] and result["data"]["matches"] == 1, result
        return result["data"]["elements"][0]["ref"]

    reference = save_ref()
    assert agent.call("begin_task", title="Show save", mode="guide", pace_ms=100)["mode"] == "guide"
    assert agent.call("act", ref=reference, action={"action": "click"})["isError"]
    assert agent.call("close", window=window)["isError"]
    start = time.monotonic()
    for kind in ["highlight", "clear_highlight"]:
        result = agent.call("act", ref=reference, action={"action": kind})
        assert result.get("ok"), (kind, result)
    assert time.monotonic() - start >= 0.09
    assert agent.call("begin_task", title="Test save", mode="operate")["ok"]
    control.expect(f"control {workspace} working")
    click = {"action": "click"}
    for name, args in [("act", dict(ref=reference, action=click)), ("close", dict(window=window))]:
        control.write(f"takeover {workspace}")
        control.expect(f"control {workspace} paused")
        pending = agent.tool(name, args)
        try:
            message = agent.lines.get(timeout=0.4)
        except queue.Empty:
            pass
        else:
            raise AssertionError(f"A paused action returned immediately {message}")
        control.write(f"resume {workspace}")
        control.expect(f"control {workspace} working")
        result = agent.receive(pending)
        assert result.get("isError") and "resumed" in str(result), result
    assert agent.call("act", ref=reference, action=click)["isError"]
    assert agent.call("observe", window=window, name="Draft")["data"]["matches"]
    if os.environ.get("TEST_PROFILE"):
        profile_reads(agent, window)
    whole = agent.call("snapshot", window=window)
    compact = agent.call("observe", window=window, role="button", name="Save")
    sizes = [len(json.dumps(value).encode()) for value in (whole, compact)]
    print("Structured bytes, snapshot and filtered observe", sizes)
    assert sizes[1] < sizes[0]
    reference = compact["data"]["elements"][0]["ref"]
    invalid = dict(window=window, wait_ms=500)
    assert agent.call("act", ref=reference, action=click, obsevre=invalid)["isError"]
    assert agent.call("act", ref=reference, action=click, observe=invalid)["isError"]
    check = dict(window=window, name="Saved 1", wait_ms=2000)
    result = agent.call("act", ref=reference, action=click, observe=check)
    assert result["data"]["action_done"] and result["data"]["observation"]["matches"], result
    assert agent.call("observe", window=window, name="missing", wait_ms=100)["data"]["timed_out"]
    assert agent.call("act", ref=reference, action=click)["isError"]
    assert agent.call("close", window=window)["ok"]


def check_vision(agent):
    markup = """<body style="font:64px sans-serif"><canvas width="750" height="200"></canvas>
    <script>const ctx=document.querySelector("canvas").getContext("2d");
    ctx.font="65px sans-serif"; ctx.fillText("Crown Desktop",20,85);
    let width=10; ctx.fillStyle="red"; setInterval(()=>{
    ctx.fillRect(10,160,width,20); width+=10;},150);</script>"""
    window = agent.call("open_url",url="data:text/html," + quote(markup))["data"]["window"]["identifier"]
    assert agent.call("watch_window", window=window, wait_ms=5500)["isError"]
    changed=agent.call("watch_window",window=window,wait_ms=3000)
    assert changed.get("changed") and changed["frames"]>=2, changed
    reading=agent.call("read_image_text",window=window)
    assert reading.get("untrusted_content"), reading
    words = reading["data"]["reading"]["words"]
    assert any("Desktop" in item["text"] and item["pixels"][2]>0 for item in words), words
    assert agent.call("close", window=window)["ok"]
    print("Canvas text recognition and visual change checks passed")


def check_generated(agent, session, root):
    markup = """<title>Semantic test</title>
    <button onmousedown="window.pointerUsed = true" onclick="
      document.querySelector('output').textContent = window.pointerUsed ? 'Pointer' : 'Activated'
    ">Apply</button><output>Ready</output>
    <button>Duplicate</button><button>Duplicate</button>
    <button disabled>Apply</button><button hidden>Apply</button><button disabled>Blocked</button>
    <div role="tab" tabindex="0">ARIA tab</div><select aria-label="Choose"><option>First</option></select>
    <input aria-label="Existing" value="Original">
    <script>document.querySelector('[aria-label=Existing]').select()</script>
    <input aria-label="Locked" readonly>
    <input aria-label="Trick" onfocus="document.querySelector('#message').focus()">
    <input id="message" aria-label="Message"><input type="password" aria-label="Private">"""
    page = agent.call("open_url", url="data:text/html," + quote(markup))
    assert "data" in page, page
    window = page["data"]["window"]["identifier"]
    assert agent.call("observe", window=window, name="Apply", wait_ms=2500)["data"]["matches"]
    button, field = "ui_browser_button", "ui_browser_textbox"
    assert button not in agent.tools()
    result = agent.call("configure_mcp", action="generate", window=window)
    assert set(result.get("tools", [])) == {button, field}, result
    assert "notifications/tools/list_changed" in agent.notifications, agent.notifications
    assert {button, field} <= agent.tools()
    assert result["persistent"]
    cache = root / "crownos/computer-use/tools-v2" / "Test".encode().hex()
    assert {p.name for p in cache.iterdir()} == {button, field}
    assert all(p.stat().st_size == 0 for p in cache.iterdir())
    assert button not in session("Different").tools()
    assert agent.call("configure_mcp",action="export",tool="missing")["isError"]
    profile = agent.call("configure_mcp",action="export",tool=button)["mcpServers"][button]
    assert profile == dict(command="crownos-computer-use",args=["mcp","--tool",button])
    limited = session("Limited", args=profile["args"])
    assert limited.tools() == {button,"begin_task","end_task","list_windows","observe","make_visible","open_url"}
    assert limited.call(button,window=window,name="Apply")["data"]["bounds"]
    assert limited.call("configure_mcp", action="generate", window=window)["isError"]
    assert limited.call("launch",command=["/usr/bin/true"])["isError"]
    fresh = session()
    assert {button, field} <= fresh.tools()
    assert fresh.call("begin_task", title="Other agent")["ok"]
    assert fresh.call(button, window=window, name="Apply", operation="activate")["isError"]
    assert agent.call("begin_task", title="Guide me", mode="guide")["ok"]
    location = agent.call(button, window=window, name="Apply")
    assert location["data"]["bounds"]["width"] > 0, location
    assert agent.call(button, window=window, name="Apply", operation="highlight")["ok"]
    assert agent.call(button, window=window, name="Apply", operation="activate")["isError"]
    assert agent.call("begin_task", title="Apply changes")["ok"]
    assert agent.call(button, window=window, name="Duplicate", operation="activate")["isError"]
    assert agent.call(field, window=window, name="Private", operation="type_text", text="test")["isError"]
    assert agent.call(button, window=window, name="Blocked", operation="activate")["isError"]
    assert agent.call(field, window=window, name="Existing", operation="type_text", text="New")["isError"]
    assert agent.call("observe", window=window, name="Existing", text="Original")["data"]["matches"]
    diverted = agent.call(field, window=window, name="Trick", operation="type_text", text="Wrong")
    changed = agent.call("observe", window=window, role="textbox", text="Wrong")["data"]["elements"]
    assert diverted.get("ok") and [e["name"] for e in changed] == ["Trick"], (diverted, changed)
    locked = agent.call(field, window=window, name="Locked", operation="type_text", text="Refused")
    assert locked.get("isError"), locked
    assert not agent.call("observe", window=window, text="Refused")["data"]["matches"]
    assert agent.call("observe", window=window, name="Ready")["data"]["matches"]
    response = agent.call(field, window=window, name="Message", operation="type_text", text="Hello",
                          observe=dict(window=window, role="textbox", name="Message", text="Hello", wait_ms=1000))
    assert response.get("data", {}).get("observation", {}).get("matches") == 1, response
    assert response["data"]["value_matches"]
    response = agent.call(button, window=window, name="Apply", operation="activate",
                          observe=dict(window=window, role="static_text", name="Activated", wait_ms=1000))
    assert response.get("data", {}).get("observation", {}).get("matches") == 1, response
    unchecked = agent.call(button, window=window, name="Apply", operation="activate")
    assert unchecked["dispatched"] and not unchecked["verified"] and "ok" not in unchecked, unchecked
    assert page["data"]["window"]["state"]["agent_workspace"]
    placement = agent.call("make_visible", window=window)
    assert placement.get("on_user_workspace"), placement
    assert agent.call(button, window=window, name="Apply", operation="activate")["isError"]
    assert agent.call(button, window=window, name="Apply", operation="highlight")["ok"]
    assert agent.call("configure_mcp", action="remove", tool=button)["removed"] == button
    assert button not in agent.tools() and button not in session().tools()
    assert button not in fresh.tools()
    fallback = session("memory", root / "context_access.ron")
    result = fallback.call("configure_mcp", action="generate", window=window)
    assert not result["persistent"] and button in fallback.tools(), result
    assert fallback.call(button, window=window, name="Apply")["data"]["bounds"]
    assert agent.call("configure_mcp", action="auto", enabled=True)["automatic"]
    assert button in agent.call("observe", window=window, name="Apply")["data"]["tools"]
    assert button in agent.tools()
    assert not agent.call("configure_mcp", action="auto", enabled=False)["automatic"]
    assert button in agent.call("configure_mcp", action="list")["tools"]
    assert agent.call("close", window=window)["ok"]
    print("Dynamic MCP discovery, semantic activation and cache checks passed")


def check_accessibility(agent):
    probe = Path(__file__).with_name("accessible_windows.py")
    process = agent.call("launch", command=[sys.executable, str(probe.absolute())])

    def windows():
        found = {w["title"]: w["identifier"] for w in agent.call("list_windows")["data"]["windows"]
                 if w["pid"] == process["pid"] and w["state"]["agent_workspace"]}
        if {"First editor", "Second editor"} <= found.keys():
            return found["First editor"], found["Second editor"]

    first, second = wait_for(windows)

    def ready():
        result = agent.call("observe", window=first, name="Apply", include_bounds=True)
        if result.get("data", {}).get("matches", 0) >= 1:
            return result
        ready.last = result

    try:
        assert wait_for(ready)["data"]["elements"][0]["bounds"]["width"] > 0
    except TimeoutError as error:
        raise AssertionError(ready.last) from error
    generated = agent.call("configure_mcp", action="generate", window=first)
    button = next((name for name in generated.get("tools", []) if name.endswith("_button")), None)
    assert button in generated.get("tools", []), generated
    located = agent.call(button, window=first, name="Apply")
    assert located["data"]["bounds"]["width"] > 0, located
    assert agent.call(button, window=second, name="Apply")["data"]["bounds"]
    result = agent.call("act", ref=located["data"]["ref"], action={"action": "click"},
                        observe=dict(window=first, role=located["data"]["role"], name="Done", wait_ms=1800))
    assert result.get("data", {}).get("observation", {}).get("matches") == 1, result
    result = agent.call(button, window=second, name="Apply", operation="activate",
                        observe=dict(window=second, role=located["data"]["role"], name="Done", wait_ms=1800))
    assert result.get("data", {}).get("observation", {}).get("matches") == 1, result
    fields = agent.call("observe", window=second, name="Message")
    assert fields.get("data", {}).get("matches") == 1, fields
    role = fields["data"]["elements"][0]["role"]
    field = f"ui_atspi_{role}"
    assert field in generated["tools"], (fields, generated)
    private = agent.call("observe", window=second, name="Private")["data"]["elements"]
    assert len(private) == 1 and private[0].get("secure") and "value" not in private[0], private
    assert agent.call(field, window=second, name="Private", operation="type_text", text="test")["isError"]
    assert agent.call(field, window=second, name="Locked", operation="type_text", text="Refused")["isError"]
    result = agent.call(field, window=second, name="Message", operation="type_text", text="Résumé",
                        observe=dict(window=second, role=role, name="Message", text="Résumé", wait_ms=1500))
    assert result.get("data", {}).get("observation", {}).get("matches") == 1, result
    assert result["data"]["value_matches"]
    assert agent.call(field, window=second, name="Message", operation="type_text", text="More")["isError"]
    assert not agent.call("observe", window=first, text="Résumé")["data"]["matches"]
    if os.environ.get("TEST_NATIVE_GUIDE"):
        assert agent.call(button, window=second, name="Done", operation="highlight")["isError"]
        assert agent.call("make_visible", window=second)["on_user_workspace"]
        assert agent.call("focus", window=second)["ok"]
        wait_for(lambda: any(w["identifier"] == second and w["state"]["activated"]
                             for w in agent.call("list_windows")["data"]["windows"]))
        mark = agent.call(button, window=second, name="Done", operation="highlight")
        assert mark.get("ok"), mark
        location = agent.call(button, window=second, name="Done")
        assert agent.call("act", ref=location["data"]["ref"], action={"action": "clear_highlight"})["ok"]
        print("Native guidance requests passed")
    print("AT-SPI bounds, window isolation, semantic button and text actions passed")


def check_emergency_stop(agent, other, control):
    workspace = agent.call("begin_task", title="No cursor")["workspace"]
    markup = """<script>window.count = 0</script>
    <button onclick="document.title = 'Waiting ' + ++window.count">Continue</button>"""
    page = agent.call("open_url", url="data:text/html," + quote(markup))
    window = page["data"]["window"]["identifier"]
    result = agent.call("observe", window=window, role="button", name="Continue", wait_ms=2000)
    reference = result["data"]["elements"][0]["ref"]
    assert "ui_browser_button" in agent.tools()

    def dispatch_and_wait(count):
        pending = agent.tool("ui_browser_button", dict(
            window=window, name="Continue", operation="activate",
            observe=dict(window=window, name="NeverReady", wait_ms=5000)))
        wait_for(lambda: any(w["identifier"] == window and w["title"] == f"Waiting {count}"
                             for w in other.call("list_windows")["data"]["windows"]))
        return pending

    pending = dispatch_and_wait(1)
    control.write(f"takeover {workspace}")
    control.expect(f"control {workspace} paused")
    time.sleep(0.65)
    control.write(f"resume {workspace}")
    control.expect(f"control {workspace} working")
    result = agent.receive(pending)
    assert result.get("isError") and "already dispatched" in str(result) and "resumed" in str(result), result
    pending = dispatch_and_wait(2)
    control.write("revoke-agents")
    control.expect(f"control {workspace} finished")
    result = agent.receive(pending)
    assert result.get("isError") and "already dispatched" in str(result) and "The user stopped" in str(result), result
    refused = [
        agent.call("act", ref=reference, action={"action": "click"}),
        agent.call("ui_browser_button", window=window, name="Continue", operation="activate"),
        other.call("launch", command=["/usr/bin/true"]),
    ]
    for reply in refused:
        assert reply.get("isError") and "The user stopped" in str(reply), reply
    windows = agent.call("list_windows")["data"]["windows"]
    assert any(w["identifier"] == window and w["state"]["agent_workspace"] for w in windows)
    control.write(f"takeover {workspace}")
    control.expect(f"removed {workspace}")
    print("Global stop blocks semantic actions and launches while keeping windows private")


def run(root, daemon, compositor, probe):
    runtime = root / "rt"
    runtime.mkdir(mode=0o700)
    grants = ", ".join(
        json.dumps(f"exe:{path}") + f": (scopes: [{scopes}], expires: Never)"
        for path, scopes in [(daemon, "WaylandAgentCursor, WaylandWindowControl"),
                             (probe, "WaylandAgentCursor")]
    )
    (root / "context_access.ron").write_text(
        "(ask_on_first_use: false, host_default: Deny, migrated_agents: true, grants: {"
        + grants + "})"
    )
    host = Path(os.environ["XDG_RUNTIME_DIR"]) / os.environ["WAYLAND_DISPLAY"]
    env = dict(os.environ, HOME=str(root), XDG_DATA_HOME=str(root), XDG_CONFIG_HOME=str(root),
               XDG_CACHE_HOME=str(root), CROWN_BACKEND="winit", CROWN_CONFIG_DIR=str(root),
               XDG_RUNTIME_DIR=str(runtime), WAYLAND_DISPLAY=str(host),
               CROWN_XWAYLAND_SATELLITE="/nonexistent/xwayland-satellite",
               DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent/bus", RUST_LOG="warn", TOKIO_WORKER_THREADS="2")
    for key in ["WORKSPACE", "DISPLAY", "WAYLAND_SOCKET", "CROWNOS_AGENT_NAME"]:
        env.pop(key, None)
    processes = []

    def start(*args, pipe=False, cache_home=root):
        output = subprocess.PIPE if pipe else subprocess.DEVNULL
        process = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=output, text=True,
                                   env=dict(env, XDG_CACHE_HOME=str(cache_home)), start_new_session=True)
        processes.append(process)
        return process

    def session(client_name="test", cache_home=root, args=("mcp",)):
        agent = Connection(start(daemon, *args, pipe=True, cache_home=cache_home))
        init = agent.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                          clientInfo=dict(name=client_name, version="1")))
        agent.receive(init)
        agent.write('{"jsonrpc":"2.0","method":"notifications/initialized"}')
        return agent

    try:
        start(compositor)
        env["WAYLAND_DISPLAY"] = wait_for(
            lambda: next((s.name for s in runtime.glob("wayland-*") if s.is_socket()), None)
        )
        if os.environ.get("TEST_GTK"):
            env["ATSPI_DBUS_IMPLEMENTATION"] = "dbus-daemon"
            bus = start("dbus-daemon", "--session", "--nofork", "--print-address", pipe=True)
            env["DBUS_SESSION_BUS_ADDRESS"] = bus.stdout.readline().strip()
            env["GTK_A11Y"] = "atspi"
        start(daemon)
        wait_for((runtime / "crownos" / "crownos-computer-use.sock").is_socket)
        agent = session()
        workspace = agent.call("begin_task", title="Test workspace")["workspace"]
        control = Connection(start(probe, "agent", pipe=True))
        for name in ["focus", "close", "make_visible", "make_hidden"]:
            assert agent.call(name, window="missing-test-window")["isError"]
        child = agent.call("launch", command=["/usr/bin/true"])
        wait_for(lambda: not Path("/proc", str(child["pid"])).exists())
        window = agent.call("launch", command=[str(probe), "window"])
        target = wait_for(lambda: next((w for w in agent.call("list_windows")["data"]["windows"]
                                        if w["pid"] == window["pid"] and w["state"]["agent_workspace"]), None))
        other = session()
        assert other.call("begin_task", title="Second workspace")["ok"]
        assert other.call("make_hidden", window=target["identifier"])["isError"]
        check_browser(agent, control, workspace)
        check_generated(agent, session, root)
        if os.environ.get("TEST_OCR"):
            check_vision(agent)
        if os.environ.get("TEST_GTK"):
            check_accessibility(agent)
        assert agent.call("end_task")["ok"]
        assert agent.call("begin_task", title="Test stop")["ok"]
        control.write(f"takeover {workspace}")
        control.expect(f"control {workspace} paused")
        pending = agent.tool("close", dict(window=target["identifier"]))
        control.write(f"stop {workspace}")
        control.expect(f"removed {workspace}")
        result = agent.receive(pending)
        assert result.get("isError") and "The user stopped" in str(result), result
        if os.environ.get("TEST_WORKSPACE_CONTROLS"):
            check_emergency_stop(session(), other, control)
        if test := os.environ.get("TEST_SUJA"):
            subprocess.run([test, "--ignored", "--exact", "nested_private_controls", "--nocapture"],
                           env=dict(env, SUJA_NESTED_TEST="1"), check=True, timeout=45)
            cache = root / "crownos/computer-use/tools-v2" / "Suja".encode().hex()
            assert (cache / "ui_browser_button").is_file()
        print("Nested MCP checks passed")
    finally:
        for process in reversed(processes):
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
        for process in processes:
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


if __name__ == "__main__":
    if len(sys.argv) != 4 or not __debug__:
        sys.exit("Run python3 tests/nested_mcp.py DAEMON COMPOSITOR AGENT_WORKSPACE_PROBE")
    with tempfile.TemporaryDirectory() as directory:
        run(Path(directory), *(Path(path).resolve(strict=True) for path in sys.argv[1:]))
