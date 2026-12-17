"""Axon smoke test. Only run this file inside scripts/test-live."""
import json
import os
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Inventory(BaseHTTPRequestHandler):
    def do_GET(self):
        title = "Orders" if self.path == "/orders" else "Inventory"
        body = f"""<!doctype html><meta charset="utf-8"><title>{title}</title>
            <link rel="icon" href="data:,"><h1>{title}</h1>
            <label>Search<input value="original"></label>
            <button onclick="this.innerText='Updated'">Refresh</button>
            <p>Visible only in a full snapshot.</p>
            <input type="password" value="fixture-private">
            <input type="checkbox" checked aria-label="Include orders">
            <a href="/orders">Orders</a>""".encode()
        if self.path == "/long":
            body += "".join(f"<button>Row {n}</button>" for n in range(520)).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def command(*args, write=False):
    program = "plexus-ardia --role operator" if write else "plexus-ardia"
    return ["axon", "-j", "--run", program, "ardia", *map(str, args)]


def call(*args, write=False, error=None):
    result = subprocess.run(command(*args, write=write), capture_output=True, timeout=22)
    if error:
        assert result.returncode != 0, args
        failure = json.loads(result.stderr or result.stdout)
        assert failure["code"] == error, failure
        return
    if result.returncode:
        raise AssertionError((args[:2], result.returncode, result.stderr.decode(errors="replace")[:350]))
    return json.loads(result.stdout)


def wait(predicate, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.08)
    raise AssertionError(f"Timed out waiting for {predicate}")


def ready():
    try:
        status = call("status")
        if status["started"] and status.get("active-tab"):
            return status
    except AssertionError:
        return None


def row(view, name):
    return next(r for r in view["elements"] if r.get("name") == name and r["role"] != "text")


def exercise(url):
    call("status", error="unavailable")
    with subprocess.Popen(["plexus-ardia", "browser"], stderr=subprocess.DEVNULL) as browser:
        try:
            start = wait(ready)
            assert start["protocol"] == 4
            print("Ardia", start["version"], "protocol", start["protocol"])
            directory = Path.home() / ".local/share/plexus-ardia/browser"
            assert directory.stat().st_mode & 0o777 == 0o700
            profile = next(p for p in call("profiles", "list") if p["default"])
            before = call("tabs", "list", "--profile", profile["id"])
            call("tabs", "open", "--url", url, error="forbidden")
            call("tabs", "open", "--url", "file:///tmp", write=True, error="invalid-argument")
            assert call("tabs", "list") == before

            stream = subprocess.Popen(command("events", "--limit", 3), stdout=subprocess.PIPE)
            # Ardia can bind a short socket name before renaming it.
            # Wait for the accepted stream socket under this private directory.
            def subscribed():
                for record in Path("/proc/net/unix").read_text().splitlines()[1:]:
                    fields = record.split()
                    if len(fields) == 8 and fields[5] == "03" and fields[7].startswith(f"{directory}/"):
                        return True
                return False

            wait(subscribed)
            tab = call("tabs", "open", "--url", url, write=True)["tab"]
            target = ["--tab", tab]

            def loaded():
                return any(t["id"] == tab and t["title"] == "Inventory" and not t["loading"]
                           for t in call("tabs", "list"))

            wait(loaded)
            assert call("status")["active-tab"] == start["active-tab"]
            view = call("page", "snapshot", *target)
            assert "fixture-private" not in str(view)
            assert any(r.get("redacted") for r in view["elements"])
            button = ["--reference", row(view, "Refresh")["reference"]]
            query = ["--reference", row(view, "Search")["reference"]]
            call("page", "click", *target, *button, error="forbidden")
            call("page", "type", *target, *query, "--text", "denied", error="forbidden")
            unchanged = call("page", "snapshot", *target)
            assert row(unchanged, "Search")["value"] == "original"
            assert row(unchanged, "Refresh")
            print("Reader denied, page unchanged, password redacted")

            call("page", "type", *target, *query, "--text", "café", "--clear", "true", write=True)
            call("page", "click", *target, *button, write=True)
            patch = call("page", "delta", *target, "--since", unchanged["generation"])
            assert any(r.get("name") == "Updated" for r in patch["changed"]), patch
            updated = call("page", "snapshot", *target, "--interactive", "true")
            assert row(updated, "Search")["value"] == "café"
            assert row(updated, "Updated")
            assert not any(r["role"] == "heading" for r in updated["elements"])
            stale = call("page", "delta", *target, "--since", 99999999)
            assert any(r.get("name") == "Updated" for r in stale["replacement"])
            call("page", "click", *target, "--reference", "e999999", write=True, error="not-delivered")
            print("Unicode entry, click, changed row, stale generation recovery and invalid reference")

            image = Path("/tmp/viewport.jpg")
            subprocess.run(["axon", "--raw-field", "jpeg", "-o", image, "--run", "plexus-ardia",
                            "ardia", "page", "screenshot", *target, "--max-edge", "840"],
                           check=True, timeout=20)
            assert image.read_bytes().startswith(b"\xff\xd8\xff")
            assert image.stat().st_mode & 0o777 == 0o600
            result = call("page", "navigate", *target, "--url", url + "orders", write=True)
            assert result["url"] == url + "orders"
            assert call("status")["active-tab"] == start["active-tab"]
            result = call("handoff", *target, "--reason", "Review the order", "--seconds", "1",
                          "--focus", "false", write=True)
            assert result["outcome"] == "timeout"
            call("tabs", "close", *target, write=True)
            wait(lambda: all(t["id"] != tab for t in call("tabs", "list")))
            events = [json.loads(line) for line in stream.communicate(timeout=7)[0].splitlines()]
            assert stream.returncode == 0
            assert [e["kind"] for e in events[:2]] == ["opened", "navigated"], events
            assert events[-1]["kind"] in {"navigated", "closed"}
            assert all(e["tab"] == tab for e in events)
            print("JPEG", image.stat().st_size, "bytes, navigation, three ordered events, focus retained")

            print("Timed handoff and tab close")

            large = call("tabs", "open", "--url", url + "long", write=True)["tab"]
            target = ["--tab", large, "--interactive", "true"]
            wait(lambda: any(t["id"] == large and t["title"] == "Inventory" and not t["loading"]
                             for t in call("tabs", "list")))
            default = call("page", "snapshot", *target)
            assert default["truncated"] and len(default["elements"]) == 400
            expanded = [*target, "--max-refs", "800", "--max-text-bytes", "131072"]
            view = call("page", "snapshot", *expanded)
            assert row(view, "Row 519") and not view["truncated"]
            reset = call("page", "delta", *expanded, "--since", 99999999)
            assert reset["replacement"] == view["elements"]
            call("tabs", "close", "--tab", large, write=True)
            print("Large page", len(view["elements"]), "controls, limits retained on resync")
        finally:
            browser.terminate()
            browser.wait(timeout=8)

    # This second browser has no visible window for a person to answer.
    os.environ["PLEXUS_ARDIA_DATA_DIR"] = "/tmp/background"
    with subprocess.Popen(["plexus-ardia", "browser", "--background"], stderr=subprocess.DEVNULL) as browser:
        try:
            wait(ready)
            tab = call("tabs", "open", "--url", url, write=True)["tab"]
            call("handoff", "--tab", tab, "--reason", "Review", "--seconds", 1,
                 write=True, error="handoff-unavailable")
            print("Explicit background handoff refusal")
        finally:
            browser.terminate()
            browser.wait(timeout=8)


if __name__ == "__main__":
    if Path(__file__) != Path("/opt/live.py") or os.getenv("HOME") != "/home/test":
        raise SystemExit("Run scripts/test-live to use a disposable environment.")
    Path(os.environ["XDG_RUNTIME_DIR"]).mkdir(parents=True, mode=0o700)
    Path("/tmp/.X11-unix").mkdir(mode=0o1777)
    display = subprocess.Popen(
        ["Xvfb", ":95", "-screen", "0", "1440x1000x24", "-nolisten", "tcp", "-noreset"],
        stderr=subprocess.DEVNULL,
    )
    wait(lambda: Path("/tmp/.X11-unix/X95").is_socket())
    with ThreadingHTTPServer(("127.0.0.1", 0), Inventory) as http:
        threading.Thread(target=http.serve_forever, daemon=True).start()
        exercise(f"http://127.0.0.1:{http.server_port}/")
    display.terminate()
    display.wait(timeout=5)
    print("PASS • all 13 methods via Axon")
